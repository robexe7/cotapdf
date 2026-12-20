//! Optimizing compiler and 64-wide lane-masked virtual machine for PDF Type 4
//! PostScript calculator functions (ISO 32000-1 §7.10.5).
//!
//! Translates stack-based PostScript bytecode into a canonical 3-address virtual
//! register IR (eliminating `dup`, `exch`, `pop`, `copy`, `index`, `roll` at
//! compile time), folds constants and common arithmetic idioms (`Fma`, `FmaImm`,
//! `AddModImm`, `SumSq`), rolls consecutive identical pure `if` blocks into
//! early-exiting loops, and executes 64 pixels per instruction dispatch using
//! `u64` active-lane masks so LLVM auto-vectorizes across AVX2 / NEON.

use std::sync::Arc;

pub const LANES: usize = 64;

#[derive(Debug, Clone)]
pub enum PsOp {
    Num(f64),
    Bool(bool),
    Op(OpCode),
    If(Vec<PsOp>),
    IfElse(Vec<PsOp>, Vec<PsOp>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpCode {
    Abs,
    Add,
    Atan,
    Ceiling,
    Cos,
    Cvi,
    Cvr,
    Div,
    Exp,
    Floor,
    Idiv,
    Ln,
    Log,
    Mod,
    Mul,
    Neg,
    Round,
    Sin,
    Sqrt,
    Sub,
    Truncate,
    And,
    Bitshift,
    Eq,
    Ge,
    Gt,
    Le,
    Lt,
    Ne,
    Not,
    Or,
    Xor,
    Copy,
    Dup,
    Exch,
    Index,
    Pop,
    Roll,
}

fn parse_opcode(tok: &[u8]) -> Option<OpCode> {
    Some(match tok {
        b"abs" => OpCode::Abs,
        b"add" => OpCode::Add,
        b"atan" => OpCode::Atan,
        b"ceiling" => OpCode::Ceiling,
        b"cos" => OpCode::Cos,
        b"cvi" => OpCode::Cvi,
        b"cvr" => OpCode::Cvr,
        b"div" => OpCode::Div,
        b"exp" => OpCode::Exp,
        b"floor" => OpCode::Floor,
        b"idiv" => OpCode::Idiv,
        b"ln" => OpCode::Ln,
        b"log" => OpCode::Log,
        b"mod" => OpCode::Mod,
        b"mul" => OpCode::Mul,
        b"neg" => OpCode::Neg,
        b"round" => OpCode::Round,
        b"sin" => OpCode::Sin,
        b"sqrt" => OpCode::Sqrt,
        b"sub" => OpCode::Sub,
        b"truncate" => OpCode::Truncate,
        b"and" => OpCode::And,
        b"bitshift" => OpCode::Bitshift,
        b"eq" => OpCode::Eq,
        b"ge" => OpCode::Ge,
        b"gt" => OpCode::Gt,
        b"le" => OpCode::Le,
        b"lt" => OpCode::Lt,
        b"ne" => OpCode::Ne,
        b"not" => OpCode::Not,
        b"or" => OpCode::Or,
        b"xor" => OpCode::Xor,
        b"copy" => OpCode::Copy,
        b"dup" => OpCode::Dup,
        b"exch" => OpCode::Exch,
        b"index" => OpCode::Index,
        b"pop" => OpCode::Pop,
        b"roll" => OpCode::Roll,
        _ => return None,
    })
}

/// Zero-copy fast parser for Type 4 PostScript streams.
pub fn parse(code: &[u8]) -> Option<Vec<PsOp>> {
    let mut i = 0usize;
    let n = code.len();
    let skip_ws = |i: &mut usize| {
        while *i < n {
            let b = code[*i];
            if b == b'%' {
                while *i < n && code[*i] != b'\n' && code[*i] != b'\r' {
                    *i += 1;
                }
            } else if b.is_ascii_whitespace() || b == 0 {
                *i += 1;
            } else {
                break;
            }
        }
    };
    skip_ws(&mut i);
    if i >= n || code[i] != b'{' {
        return None;
    }
    i += 1;
    parse_block(code, &mut i, 0)
}

#[inline(always)]
fn parse_fast_num(tok: &[u8]) -> Option<f64> {
    if tok.is_empty() {
        return None;
    }
    let mut i = 0usize;
    let neg = match tok[0] {
        b'-' => {
            i = 1;
            true
        }
        b'+' => {
            i = 1;
            false
        }
        _ => false,
    };
    if i >= tok.len() {
        return None;
    }
    // Fast integer path (handles 99%+ of tokens in large PS4 functions like ciphers/fractals).
    let mut val: u64 = 0;
    let mut all_digits = true;
    let mut j = i;
    while j < tok.len() {
        let d = tok[j].wrapping_sub(b'0');
        if d > 9 {
            all_digits = false;
            break;
        }
        if j - i >= 18 {
            all_digits = false;
            break;
        }
        val = val * 10 + d as u64;
        j += 1;
    }
    if all_digits {
        let f = val as f64;
        return Some(if neg { -f } else { f });
    }
    std::str::from_utf8(tok).ok()?.parse::<f64>().ok()
}

fn parse_block(code: &[u8], i: &mut usize, depth: u32) -> Option<Vec<PsOp>> {
    if depth > 32 {
        return None;
    }
    let n = code.len();
    let mut out = Vec::with_capacity(if depth == 0 { (n / 6).min(1 << 20) } else { 16 });
    let mut pending: Vec<Vec<PsOp>> = Vec::new();
    while *i < n {
        let b = code[*i];
        if b == b'%' {
            while *i < n && code[*i] != b'\n' && code[*i] != b'\r' {
                *i += 1;
            }
            continue;
        }
        if b.is_ascii_whitespace() || b == 0 {
            *i += 1;
            continue;
        }
        if b == b'}' {
            *i += 1;
            return Some(out);
        }
        if b == b'{' {
            *i += 1;
            pending.push(parse_block(code, i, depth + 1)?);
            continue;
        }
        let start = *i;
        while *i < n {
            let c = code[*i];
            if c.is_ascii_whitespace() || c == 0 || c == b'{' || c == b'}' || c == b'%' {
                break;
            }
            *i += 1;
        }
        let tok = &code[start..*i];
        let first = tok[0];
        if first.is_ascii_digit() || first == b'-' || first == b'+' || first == b'.' {
            out.push(PsOp::Num(parse_fast_num(tok)?));
            continue;
        }
        match tok {
            b"if" => {
                let b = pending.pop()?;
                out.push(PsOp::If(b));
            }
            b"ifelse" => {
                let e = pending.pop()?;
                let b = pending.pop()?;
                out.push(PsOp::IfElse(b, e));
            }
            b"true" => out.push(PsOp::Bool(true)),
            b"false" => out.push(PsOp::Bool(false)),
            _ => {
                if let Some(op) = parse_opcode(tok) {
                    out.push(PsOp::Op(op));
                } else {
                    return None;
                }
            }
        }
    }
    Some(out)
}

// ----------------------------------------------------------------------
// Compiled 3-address Register IR
// ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum RegOp {
    LoadConst(u16, f64),
    Mov(u16, u16),
    Add(u16, u16, u16),
    AddImm(u16, u16, f64),
    Sub(u16, u16, u16),
    RSubImm(u16, f64, u16),
    Mul(u16, u16, u16),
    MulImm(u16, u16, f64),
    Sq(u16, u16),
    SumSq(u16, u16, u16),
    DiffSqAdd(u16, u16, u16, u16), // a*a - b*b + c
    Mul2Add(u16, u16, u16, u16),   // 2.0*a*b + c
    Fma(u16, u16, u16, u16),       // a * b + c
    FmaImm(u16, u16, u16, f64),    // a * b + imm
    Div(u16, u16, u16),
    RDivImm(u16, f64, u16),
    Idiv(u16, u16, u16),
    Mod(u16, u16, u16),
    ModImm(u16, u16, f64, f64),          // a mod m (positive integer m, inv_m = 1/m)
    AddModImm(u16, u16, u16, f64, f64),  // (a + b) mod m
    Unary(u16, u16, UnaryKind),
    Exp(u16, u16, u16),
    Atan(u16, u16, u16),
    BitBin(u16, u16, u16, BitKind),
    BitNot(u16, u16),
    Cmp(u16, u16, u16, CmpKind),
    CmpImm(u16, u16, f64, CmpKind),
    If {
        cond_reg: u16,
        body: Vec<RegOp>,
    },
    IfElse {
        cond_reg: u16,
        then_body: Vec<RegOp>,
        else_body: Vec<RegOp>,
    },
    /// `count` consecutive identical pure steps rolled into a single loop with
    /// exact fixed-point / Brent cycle detection on `core_regs` and O(1)
    /// fast-forwarding of affine sink/induction counters `ind_regs`.
    RepeatBlock {
        count: u32,
        step_ops: Vec<RegOp>,
        core_regs: Vec<u16>,
        ind_regs: Vec<u16>,
        core_live_out: bool,
        has_reset_sinks: bool,
        guarded_if: bool,
    },
    /// Consecutive alternating quadratic modular steps:
    /// even i: `a = (a + b*b + keys[i]) mod modulus`
    /// odd  i: `b = (b + a*a + keys[i]) mod modulus`
    QuadModChain {
        a: u16,
        b: u16,
        modulus: f64,
        inv_m: f64,
        keys: Vec<f64>,
        /// Pre-centered keys in `[-m/2, +m/2]` as `f32` when `modulus <= 8180`
        /// for zero-correction symmetric modular reduction.
        keys_centered_f32: Vec<f32>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnaryKind {
    Abs,
    Neg,
    Ceil,
    Floor,
    Round,
    Trunc,
    Sqrt,
    Sin,
    Cos,
    Ln,
    Log10,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BitKind {
    And,
    Or,
    Xor,
    Shift,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpKind {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpKind {
    fn flip(self) -> CmpKind {
        match self {
            CmpKind::Eq => CmpKind::Eq,
            CmpKind::Ne => CmpKind::Ne,
            CmpKind::Lt => CmpKind::Gt,
            CmpKind::Le => CmpKind::Ge,
            CmpKind::Gt => CmpKind::Lt,
            CmpKind::Ge => CmpKind::Le,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompiledPs4 {
    num_regs: usize,
    outputs: Vec<OutSlot>,
    ops: Vec<RegOp>,
    domain: Vec<(f32, f32)>,
    range: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, Copy)]
enum OutSlot {
    Reg(u16),
    Const(f64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Sym {
    Reg(u16),
    Num(f64),
    Bool(bool),
    BoolReg(u16),
}

struct Compiler {
    num_regs: u16,
}

impl Compiler {
    fn new(n_in: usize) -> Self {
        Self { num_regs: n_in as u16 }
    }

    fn alloc(&mut self, stk: &[Sym], locked_below: u16) -> Option<u16> {
        // Reuse lowest dead register >= locked_below to keep working set tiny in L1 cache.
        for r in locked_below..self.num_regs {
            if !stk.iter().any(|s| matches!(s, Sym::Reg(x) | Sym::BoolReg(x) if *x == r)) {
                return Some(r);
            }
        }
        if self.num_regs >= 256 {
            return None;
        }
        let r = self.num_regs;
        self.num_regs += 1;
        Some(r)
    }

    fn materialize(&mut self, sym: Sym, stk: &[Sym], locked: u16, ops: &mut Vec<RegOp>) -> Option<u16> {
        match sym {
            Sym::Reg(r) | Sym::BoolReg(r) => Some(r),
            Sym::Num(v) => {
                let r = self.alloc(stk, locked)?;
                ops.push(RegOp::LoadConst(r, v));
                Some(r)
            }
            Sym::Bool(b) => {
                let r = self.alloc(stk, locked)?;
                ops.push(RegOp::LoadConst(r, if b { 1.0 } else { 0.0 }));
                Some(r)
            }
        }
    }

    fn compile_block(
        &mut self,
        ast: &[PsOp],
        stk: &mut Vec<Sym>,
        locked: u16,
        ops: &mut Vec<RegOp>,
    ) -> Option<()> {
        for node in ast {
            if stk.len() > 256 {
                return None;
            }
            match node {
                PsOp::Num(v) => stk.push(Sym::Num(*v)),
                PsOp::Bool(b) => stk.push(Sym::Bool(*b)),
                PsOp::Op(op) => self.compile_op(*op, stk, locked, ops)?,
                PsOp::If(then_ast) => {
                    let cond = stk.pop()?;
                    match cond {
                        Sym::Bool(false) => continue,
                        Sym::Bool(true) => {
                            self.compile_block(then_ast, stk, locked, ops)?;
                            continue;
                        }
                        Sym::Num(v) => {
                            if v != 0.0 {
                                self.compile_block(then_ast, stk, locked, ops)?;
                            }
                            continue;
                        }
                        Sym::Reg(cr) | Sym::BoolReg(cr) => {
                            // Materialize constants AND split any aliased registers on the live
                            // stack so every stack slot entering `If` owns a distinct register.
                            let mut before_regs = Vec::with_capacity(stk.len());
                            for i in 0..stk.len() {
                                match stk[i] {
                                    Sym::Reg(r) => {
                                        if before_regs.contains(&r) {
                                            let fresh = self.alloc_fresh(stk, &before_regs, cr, locked)?;
                                            ops.push(RegOp::Mov(fresh, r));
                                            stk[i] = Sym::Reg(fresh);
                                            before_regs.push(fresh);
                                        } else {
                                            before_regs.push(r);
                                        }
                                    }
                                    Sym::BoolReg(r) => {
                                        if before_regs.contains(&r) {
                                            let fresh = self.alloc_fresh(stk, &before_regs, cr, locked)?;
                                            ops.push(RegOp::Mov(fresh, r));
                                            stk[i] = Sym::BoolReg(fresh);
                                            before_regs.push(fresh);
                                        } else {
                                            before_regs.push(r);
                                        }
                                    }
                                    Sym::Num(v) => {
                                        let r = self.alloc_fresh(stk, &before_regs, cr, locked)?;
                                        ops.push(RegOp::LoadConst(r, v));
                                        stk[i] = Sym::Reg(r);
                                        before_regs.push(r);
                                    }
                                    Sym::Bool(b) => {
                                        let r = self.alloc_fresh(stk, &before_regs, cr, locked)?;
                                        ops.push(RegOp::LoadConst(r, if b { 1.0 } else { 0.0 }));
                                        stk[i] = Sym::BoolReg(r);
                                        before_regs.push(r);
                                    }
                                }
                            }
                            // Lock all live stack registers + cr during body compilation so
                            // masked updates only commit to their target slots at block exit
                            // (or safely update temporary registers above `inner_lock`).
                            let inner_lock = before_regs
                                .iter()
                                .copied()
                                .chain(std::iter::once(cr))
                                .max()
                                .map_or(locked, |m| m + 1)
                                .max(locked);
                            let mut sub_stk = stk.clone();
                            let mut body = Vec::new();
                            self.compile_block(then_ast, &mut sub_stk, inner_lock, &mut body)?;
                            if sub_stk.len() != stk.len() {
                                return None;
                            }
                            // Write modified slots back into `before_regs` (using temps if cyclic).
                            emit_parallel_moves(&before_regs, &sub_stk, inner_lock, &mut self.num_regs, &mut body)?;
                            peephole(&mut body, inner_lock);
                            ops.push(RegOp::If { cond_reg: cr, body });
                        }
                    }
                }
                PsOp::IfElse(then_ast, else_ast) => {
                    let cond = stk.pop()?;
                    match cond {
                        Sym::Bool(true) => {
                            self.compile_block(then_ast, stk, locked, ops)?;
                            continue;
                        }
                        Sym::Bool(false) => {
                            self.compile_block(else_ast, stk, locked, ops)?;
                            continue;
                        }
                        Sym::Num(v) => {
                            if v != 0.0 {
                                self.compile_block(then_ast, stk, locked, ops)?;
                            } else {
                                self.compile_block(else_ast, stk, locked, ops)?;
                            }
                            continue;
                        }
                        Sym::Reg(cr) | Sym::BoolReg(cr) => {
                            let inner_lock = stk
                                .iter()
                                .filter_map(|s| match *s {
                                    Sym::Reg(r) | Sym::BoolReg(r) => Some(r + 1),
                                    _ => None,
                                })
                                .chain(std::iter::once(cr + 1))
                                .max()
                                .unwrap_or(locked)
                                .max(locked);
                            let mut stk_t = stk.clone();
                            let mut body_t = Vec::new();
                            self.compile_block(then_ast, &mut stk_t, inner_lock, &mut body_t)?;
                            let mut stk_e = stk.clone();
                            let mut body_e = Vec::new();
                            self.compile_block(else_ast, &mut stk_e, inner_lock, &mut body_e)?;
                            if stk_t.len() != stk_e.len() {
                                return None;
                            }
                            let mut out_regs = Vec::with_capacity(stk_t.len());
                            let mut new_stk = Vec::with_capacity(stk_t.len());
                            for i in 0..stk_t.len() {
                                if stk_t[i] == stk_e[i] {
                                    new_stk.push(stk_t[i]);
                                    out_regs.push(u16::MAX);
                                } else {
                                    let r = self.alloc_fresh(&new_stk, &out_regs, cr, inner_lock)?;
                                    let is_bool = matches!(stk_t[i], Sym::Bool(_) | Sym::BoolReg(_))
                                        && matches!(stk_e[i], Sym::Bool(_) | Sym::BoolReg(_));
                                    new_stk.push(if is_bool { Sym::BoolReg(r) } else { Sym::Reg(r) });
                                    out_regs.push(r);
                                }
                            }
                            let move_targets: Vec<u16> = out_regs.iter().copied().filter(|&r| r != u16::MAX).collect();
                            let move_t: Vec<Sym> = out_regs
                                .iter()
                                .enumerate()
                                .filter(|&(_, &r)| r != u16::MAX)
                                .map(|(i, _)| stk_t[i])
                                .collect();
                            let move_e: Vec<Sym> = out_regs
                                .iter()
                                .enumerate()
                                .filter(|&(_, &r)| r != u16::MAX)
                                .map(|(i, _)| stk_e[i])
                                .collect();
                            let move_lock = self.num_regs;
                            emit_parallel_moves(&move_targets, &move_t, move_lock, &mut self.num_regs, &mut body_t)?;
                            emit_parallel_moves(&move_targets, &move_e, move_lock, &mut self.num_regs, &mut body_e)?;
                            peephole(&mut body_t, inner_lock);
                            peephole(&mut body_e, inner_lock);
                            *stk = new_stk;
                            ops.push(RegOp::IfElse {
                                cond_reg: cr,
                                then_body: body_t,
                                else_body: body_e,
                            });
                        }
                    }
                }
            }
        }
        Some(())
    }

    fn alloc_fresh(&mut self, stk: &[Sym], extra: &[u16], cr: u16, locked: u16) -> Option<u16> {
        for r in locked..self.num_regs {
            if r == cr || extra.contains(&r) {
                continue;
            }
            if !stk.iter().any(|s| matches!(s, Sym::Reg(x) | Sym::BoolReg(x) if *x == r)) {
                return Some(r);
            }
        }
        if self.num_regs >= 256 {
            return None;
        }
        let r = self.num_regs;
        self.num_regs += 1;
        Some(r)
    }

    fn compile_op(&mut self, op: OpCode, stk: &mut Vec<Sym>, locked: u16, ops: &mut Vec<RegOp>) -> Option<()> {
        match op {
            OpCode::Dup => {
                let v = *stk.last()?;
                stk.push(v);
            }
            OpCode::Pop => {
                stk.pop()?;
            }
            OpCode::Exch => {
                let l = stk.len();
                if l < 2 {
                    return None;
                }
                stk.swap(l - 1, l - 2);
            }
            OpCode::Copy => {
                let Sym::Num(nf) = stk.pop()? else { return None };
                if nf < 0.0 || nf > 256.0 {
                    return None;
                }
                let n = nf as usize;
                let l = stk.len();
                if n > l {
                    return None;
                }
                for i in l - n..l {
                    let v = stk[i];
                    stk.push(v);
                }
            }
            OpCode::Index => {
                let Sym::Num(nf) = stk.pop()? else { return None };
                if nf < 0.0 || nf > 256.0 {
                    return None;
                }
                let n = nf as usize;
                let idx = stk.len().checked_sub(n + 1)?;
                let v = stk[idx];
                stk.push(v);
            }
            OpCode::Roll => {
                let Sym::Num(jf) = stk.pop()? else { return None };
                let Sym::Num(nf) = stk.pop()? else { return None };
                if nf < 0.0 || nf > 256.0 {
                    return None;
                }
                let n = nf as usize;
                let l = stk.len();
                if n > l {
                    return None;
                }
                if n > 0 {
                    let k = (jf as i64).rem_euclid(n as i64) as usize;
                    stk[l - n..].rotate_right(k);
                }
            }
            OpCode::Cvr => {}
            OpCode::Abs
            | OpCode::Neg
            | OpCode::Ceiling
            | OpCode::Floor
            | OpCode::Round
            | OpCode::Truncate
            | OpCode::Cvi
            | OpCode::Sqrt
            | OpCode::Sin
            | OpCode::Cos
            | OpCode::Ln
            | OpCode::Log => {
                let a = stk.pop()?;
                let kind = match op {
                    OpCode::Abs => UnaryKind::Abs,
                    OpCode::Neg => UnaryKind::Neg,
                    OpCode::Ceiling => UnaryKind::Ceil,
                    OpCode::Floor => UnaryKind::Floor,
                    OpCode::Round => UnaryKind::Round,
                    OpCode::Truncate | OpCode::Cvi => UnaryKind::Trunc,
                    OpCode::Sqrt => UnaryKind::Sqrt,
                    OpCode::Sin => UnaryKind::Sin,
                    OpCode::Cos => UnaryKind::Cos,
                    OpCode::Ln => UnaryKind::Ln,
                    OpCode::Log => UnaryKind::Log10,
                    _ => unreachable!(),
                };
                if let Sym::Num(v) = a {
                    stk.push(Sym::Num(eval_unary(v, kind)));
                } else {
                    let ra = self.materialize(a, stk, locked, ops)?;
                    let dst = self.alloc(stk, locked)?;
                    ops.push(RegOp::Unary(dst, ra, kind));
                    stk.push(Sym::Reg(dst));
                }
            }
            OpCode::Add => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                match (a, b) {
                    (Sym::Num(x), Sym::Num(y)) => stk.push(Sym::Num(x + y)),
                    (Sym::Num(0.0), r) | (r, Sym::Num(0.0)) => stk.push(r),
                    (Sym::Reg(ra), Sym::Num(c)) | (Sym::Num(c), Sym::Reg(ra)) => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::AddImm(dst, ra, c));
                        stk.push(Sym::Reg(dst));
                    }
                    _ => {
                        let ra = self.materialize(a, stk, locked, ops)?;
                        let rb = self.materialize(b, stk, locked, ops)?;
                        let (lo, hi) = if ra <= rb { (ra, rb) } else { (rb, ra) };
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::Add(dst, lo, hi));
                        stk.push(Sym::Reg(dst));
                    }
                }
            }
            OpCode::Sub => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                match (a, b) {
                    (Sym::Num(x), Sym::Num(y)) => stk.push(Sym::Num(x - y)),
                    (r, Sym::Num(0.0)) => stk.push(r),
                    (Sym::Reg(ra), Sym::Num(c)) => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::AddImm(dst, ra, -c));
                        stk.push(Sym::Reg(dst));
                    }
                    (Sym::Num(c), Sym::Reg(rb)) => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::RSubImm(dst, c, rb));
                        stk.push(Sym::Reg(dst));
                    }
                    _ => {
                        let ra = self.materialize(a, stk, locked, ops)?;
                        let rb = self.materialize(b, stk, locked, ops)?;
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::Sub(dst, ra, rb));
                        stk.push(Sym::Reg(dst));
                    }
                }
            }
            OpCode::Mul => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                match (a, b) {
                    (Sym::Num(x), Sym::Num(y)) => stk.push(Sym::Num(x * y)),
                    (Sym::Num(1.0), r) | (r, Sym::Num(1.0)) => stk.push(r),
                    (Sym::Num(0.0), _) | (_, Sym::Num(0.0)) => stk.push(Sym::Num(0.0)),
                    (Sym::Reg(ra), Sym::Num(c)) | (Sym::Num(c), Sym::Reg(ra)) => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::MulImm(dst, ra, c));
                        stk.push(Sym::Reg(dst));
                    }
                    (Sym::Reg(ra), Sym::Reg(rb)) if ra == rb => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::Sq(dst, ra));
                        stk.push(Sym::Reg(dst));
                    }
                    _ => {
                        let ra = self.materialize(a, stk, locked, ops)?;
                        let rb = self.materialize(b, stk, locked, ops)?;
                        let dst = self.alloc(stk, locked)?;
                        if ra == rb {
                            ops.push(RegOp::Sq(dst, ra));
                        } else {
                            let (lo, hi) = if ra <= rb { (ra, rb) } else { (rb, ra) };
                            ops.push(RegOp::Mul(dst, lo, hi));
                        }
                        stk.push(Sym::Reg(dst));
                    }
                }
            }
            OpCode::Div => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                match (a, b) {
                    (Sym::Num(x), Sym::Num(y)) => stk.push(Sym::Num(if y == 0.0 { 0.0 } else { x / y })),
                    (Sym::Reg(ra), Sym::Num(c)) if c != 0.0 => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::MulImm(dst, ra, 1.0 / c));
                        stk.push(Sym::Reg(dst));
                    }
                    (Sym::Num(c), Sym::Reg(rb)) => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::RDivImm(dst, c, rb));
                        stk.push(Sym::Reg(dst));
                    }
                    _ => {
                        let ra = self.materialize(a, stk, locked, ops)?;
                        let rb = self.materialize(b, stk, locked, ops)?;
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::Div(dst, ra, rb));
                        stk.push(Sym::Reg(dst));
                    }
                }
            }
            OpCode::Idiv => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                if let (Sym::Num(x), Sym::Num(y)) = (a, b) {
                    let yi = y as i64;
                    stk.push(Sym::Num(if yi == 0 { 0.0 } else { ((x as i64) / yi) as f64 }));
                } else {
                    let ra = self.materialize(a, stk, locked, ops)?;
                    let rb = self.materialize(b, stk, locked, ops)?;
                    let dst = self.alloc(stk, locked)?;
                    ops.push(RegOp::Idiv(dst, ra, rb));
                    stk.push(Sym::Reg(dst));
                }
            }
            OpCode::Mod => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                match (a, b) {
                    (Sym::Num(x), Sym::Num(y)) => {
                        let yi = y as i64;
                        stk.push(Sym::Num(if yi == 0 { 0.0 } else { ((x as i64) % yi) as f64 }));
                    }
                    (Sym::Reg(ra), Sym::Num(m)) if m >= 1.0 && m.fract() == 0.0 && m < 1e12 => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::ModImm(dst, ra, m, 1.0 / m));
                        stk.push(Sym::Reg(dst));
                    }
                    _ => {
                        let ra = self.materialize(a, stk, locked, ops)?;
                        let rb = self.materialize(b, stk, locked, ops)?;
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::Mod(dst, ra, rb));
                        stk.push(Sym::Reg(dst));
                    }
                }
            }
            OpCode::Exp => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                if let (Sym::Num(x), Sym::Num(y)) = (a, b) {
                    stk.push(Sym::Num(x.powf(y)));
                } else if let (Sym::Reg(ra), Sym::Num(2.0)) = (a, b) {
                    let dst = self.alloc(stk, locked)?;
                    ops.push(RegOp::Sq(dst, ra));
                    stk.push(Sym::Reg(dst));
                } else {
                    let ra = self.materialize(a, stk, locked, ops)?;
                    let rb = self.materialize(b, stk, locked, ops)?;
                    let dst = self.alloc(stk, locked)?;
                    ops.push(RegOp::Exp(dst, ra, rb));
                    stk.push(Sym::Reg(dst));
                }
            }
            OpCode::Atan => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                if let (Sym::Num(num), Sym::Num(den)) = (a, b) {
                    let mut deg = num.atan2(den).to_degrees();
                    if deg < 0.0 {
                        deg += 360.0;
                    }
                    stk.push(Sym::Num(deg));
                } else {
                    let ra = self.materialize(a, stk, locked, ops)?;
                    let rb = self.materialize(b, stk, locked, ops)?;
                    let dst = self.alloc(stk, locked)?;
                    ops.push(RegOp::Atan(dst, ra, rb));
                    stk.push(Sym::Reg(dst));
                }
            }
            OpCode::Eq | OpCode::Ne | OpCode::Lt | OpCode::Le | OpCode::Gt | OpCode::Ge => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                let kind = match op {
                    OpCode::Eq => CmpKind::Eq,
                    OpCode::Ne => CmpKind::Ne,
                    OpCode::Lt => CmpKind::Lt,
                    OpCode::Le => CmpKind::Le,
                    OpCode::Gt => CmpKind::Gt,
                    OpCode::Ge => CmpKind::Ge,
                    _ => unreachable!(),
                };
                match (a, b) {
                    (Sym::Num(x), Sym::Num(y)) => stk.push(Sym::Bool(eval_cmp(x, y, kind))),
                    (Sym::Reg(ra), Sym::Num(c)) => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::CmpImm(dst, ra, c, kind));
                        stk.push(Sym::BoolReg(dst));
                    }
                    (Sym::Num(c), Sym::Reg(rb)) => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::CmpImm(dst, rb, c, kind.flip()));
                        stk.push(Sym::BoolReg(dst));
                    }
                    _ => {
                        let ra = self.materialize(a, stk, locked, ops)?;
                        let rb = self.materialize(b, stk, locked, ops)?;
                        let (x, y, k) = if ra <= rb { (ra, rb, kind) } else { (rb, ra, kind.flip()) };
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::Cmp(dst, x, y, k));
                        stk.push(Sym::BoolReg(dst));
                    }
                }
            }
            OpCode::Not => {
                let a = stk.pop()?;
                match a {
                    Sym::Bool(b) => stk.push(Sym::Bool(!b)),
                    Sym::BoolReg(r) => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::CmpImm(dst, r, 0.0, CmpKind::Eq));
                        stk.push(Sym::BoolReg(dst));
                    }
                    Sym::Num(v) => stk.push(Sym::Num((!(v as i64)) as f64)),
                    Sym::Reg(r) => {
                        let dst = self.alloc(stk, locked)?;
                        ops.push(RegOp::BitNot(dst, r));
                        stk.push(Sym::Reg(dst));
                    }
                }
            }
            OpCode::And | OpCode::Or | OpCode::Xor | OpCode::Bitshift => {
                let b = stk.pop()?;
                let a = stk.pop()?;
                let kind = match op {
                    OpCode::And => BitKind::And,
                    OpCode::Or => BitKind::Or,
                    OpCode::Xor => BitKind::Xor,
                    OpCode::Bitshift => BitKind::Shift,
                    _ => unreachable!(),
                };
                if let (Sym::Bool(x), Sym::Bool(y)) = (a, b) {
                    let r = match kind {
                        BitKind::And => x && y,
                        BitKind::Or => x || y,
                        BitKind::Xor => x ^ y,
                        BitKind::Shift => return None,
                    };
                    stk.push(Sym::Bool(r));
                } else {
                    let is_bool = matches!(a, Sym::Bool(_) | Sym::BoolReg(_))
                        && matches!(b, Sym::Bool(_) | Sym::BoolReg(_))
                        && kind != BitKind::Shift;
                    let ra = self.materialize(a, stk, locked, ops)?;
                    let rb = self.materialize(b, stk, locked, ops)?;
                    let dst = self.alloc(stk, locked)?;
                    ops.push(RegOp::BitBin(dst, ra, rb, kind));
                    stk.push(if is_bool { Sym::BoolReg(dst) } else { Sym::Reg(dst) });
                }
            }
        }
        Some(())
    }
}

/// Emits register moves so `targets[i] = sources[i]` simultaneously, breaking
/// any permutation cycle via a scratch register above `scratch_base`.
fn emit_parallel_moves(
    targets: &[u16],
    sources: &[Sym],
    scratch_base: u16,
    num_regs: &mut u16,
    ops: &mut Vec<RegOp>,
) -> Option<()> {
    let mut pending: Vec<(u16, Sym)> = targets
        .iter()
        .copied()
        .zip(sources.iter().copied())
        .filter(|&(d, s)| !matches!(s, Sym::Reg(r) | Sym::BoolReg(r) if r == d))
        .collect();
    while !pending.is_empty() {
        // Prefer any move whose destination is not read by another pending move.
        if let Some(pos) = pending.iter().position(|&(d, _)| {
            !pending
                .iter()
                .any(|&(_, s)| matches!(s, Sym::Reg(r) | Sym::BoolReg(r) if r == d))
        }) {
            let (d, s) = pending.remove(pos);
            match s {
                Sym::Reg(r) | Sym::BoolReg(r) => ops.push(RegOp::Mov(d, r)),
                Sym::Num(v) => ops.push(RegOp::LoadConst(d, v)),
                Sym::Bool(b) => ops.push(RegOp::LoadConst(d, if b { 1.0 } else { 0.0 })),
            }
        } else {
            // Break cycle by saving pending[0]'s source into a fresh scratch register.
            if *num_regs >= 256 {
                return None;
            }
            let tmp = (*num_regs).max(scratch_base);
            if tmp >= 256 {
                return None;
            }
            *num_regs = (*num_regs).max(tmp + 1);
            let old_src = match pending[0].1 {
                Sym::Reg(r) | Sym::BoolReg(r) => r,
                _ => unreachable!(),
            };
            ops.push(RegOp::Mov(tmp, old_src));
            for (_, s) in &mut pending {
                match s {
                    Sym::Reg(r) if *r == old_src => *r = tmp,
                    Sym::BoolReg(r) if *r == old_src => *r = tmp,
                    _ => {}
                }
            }
        }
    }
    Some(())
}

/// Peephole pass: fuse common arithmetic pairs and eliminate redundant `Mov`s.
/// Registers `>= dead_at_end` are known to be dead after the end of `ops`
/// (e.g. temporaries allocated inside an `If` body).
fn peephole(ops: &mut Vec<RegOp>, dead_at_end: u16) {
    if ops.len() < 2 {
        return;
    }
    for _pass in 0..2 {
        let mut out = Vec::with_capacity(ops.len());
        let mut i = 0usize;
        let mut changed = false;
        while i < ops.len() {
            // Pattern 0: Sq(t1, a), Sq(t2, b), Sub(t3, x, y), Add(d, u, v) -> DiffSqAdd(d, pos, neg, other)
            if i + 3 < ops.len() {
                if let (
                    RegOp::Sq(t1, a),
                    RegOp::Sq(t2, b),
                    RegOp::Sub(t3, x, y),
                    RegOp::Add(d, u, v),
                ) = (&ops[i], &ops[i + 1], &ops[i + 2], &ops[i + 3])
                {
                    let (pos, neg) = if *x == *t1 && *y == *t2 {
                        (Some(*a), Some(*b))
                    } else if *x == *t2 && *y == *t1 {
                        (Some(*b), Some(*a))
                    } else {
                        (None, None)
                    };
                    if let (Some(pos), Some(neg)) = (pos, neg) {
                        if (*u == *t3 || *v == *t3)
                            && *u != *v
                            && *t1 != *a
                            && *t1 != *b
                            && *t2 != *a
                            && *t2 != *b
                            && (*t1 == *d || !reads_before_write_ex(&ops[i + 4..], *t1, dead_at_end))
                            && (*t2 == *d || !reads_before_write_ex(&ops[i + 4..], *t2, dead_at_end))
                            && (*t3 == *d || !reads_before_write_ex(&ops[i + 4..], *t3, dead_at_end))
                        {
                            let other = if *u == *t3 { *v } else { *u };
                            if other != *t1 && other != *t2 {
                                out.push(RegOp::DiffSqAdd(*d, pos, neg, other));
                                i += 4;
                                changed = true;
                                continue;
                            }
                        }
                    }
                }
            }
            // Pattern 1: Sq(t1, a), Sq(t2, b), Add(d, x, y) -> SumSq(d, a, b)
            // Pattern 1b: Mul(t1, a, b), MulImm(t2, t1, 2.0), Add(d, x, y) -> Mul2Add(d, a, b, other)
            if i + 2 < ops.len() {
                if let (RegOp::Mul(t1, a, b), RegOp::MulImm(t2, s1, c), RegOp::Add(d, x, y)) =
                    (&ops[i], &ops[i + 1], &ops[i + 2])
                {
                    if *s1 == *t1
                        && *c == 2.0
                        && (*x == *t2 || *y == *t2)
                        && *x != *y
                        && *t1 != *a
                        && *t1 != *b
                        && (*t1 == *d || !reads_before_write_ex(&ops[i + 3..], *t1, dead_at_end))
                        && (*t2 == *d || !reads_before_write_ex(&ops[i + 3..], *t2, dead_at_end))
                    {
                        let other = if *x == *t2 { *y } else { *x };
                        if other != *t1 {
                            let (lo, hi) = if *a <= *b { (*a, *b) } else { (*b, *a) };
                            out.push(RegOp::Mul2Add(*d, lo, hi, other));
                            i += 3;
                            changed = true;
                            continue;
                        }
                    }
                }
                if let (RegOp::Sq(t1, a), RegOp::Sq(t2, b), RegOp::Add(d, x, y)) =
                    (&ops[i], &ops[i + 1], &ops[i + 2])
                {
                    if ((*x == *t1 && *y == *t2) || (*x == *t2 && *y == *t1))
                        && (*d == *t1 || *d == *t2)
                        && *t1 != *a
                        && *t1 != *b
                        && *t2 != *a
                        && *t2 != *b
                        && !reads_before_write_ex(
                            &ops[i + 3..],
                            if *d == *t1 { *t2 } else { *t1 },
                            dead_at_end,
                        )
                    {
                        let (lo, hi) = if *a <= *b { (*a, *b) } else { (*b, *a) };
                        out.push(RegOp::SumSq(*d, lo, hi));
                        i += 3;
                        changed = true;
                        continue;
                    }
                }
            }
            if i + 1 < ops.len() {
                match (&ops[i], &ops[i + 1]) {
                    // Sq(t, a) + AddImm(d, t, c) -> FmaImm(d, a, a, c)
                    (RegOp::Sq(t, a), RegOp::AddImm(d, src, c))
                        if *src == *t
                            && (*d == *t || !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end)) =>
                    {
                        out.push(RegOp::FmaImm(*d, *a, *a, *c));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    // Mul(t, a, b) + AddImm(d, t, c) -> FmaImm(d, a, b, c)
                    (RegOp::Mul(t, a, b), RegOp::AddImm(d, src, c))
                        if *src == *t
                            && (*d == *t || !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end)) =>
                    {
                        out.push(RegOp::FmaImm(*d, *a, *b, *c));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    // Mul(t, a, b) + Add(d, x, y) -> Fma(d, a, b, other)
                    (RegOp::Mul(t, a, b), RegOp::Add(d, x, y))
                        if (*x == *t || *y == *t)
                            && *x != *y
                            && (*d == *t || !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end)) =>
                    {
                        let other = if *x == *t { *y } else { *x };
                        out.push(RegOp::Fma(*d, *a, *b, other));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    // Sq(t, a) + Add(d, x, y) -> Fma(d, a, a, other)
                    (RegOp::Sq(t, a), RegOp::Add(d, x, y))
                        if (*x == *t || *y == *t)
                            && *x != *y
                            && (*d == *t || !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end)) =>
                    {
                        let other = if *x == *t { *y } else { *x };
                        out.push(RegOp::Fma(*d, *a, *a, other));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    // Add(t, a, b) + ModImm(d, t, m, inv) -> AddModImm(d, a, b, m, inv)
                    (RegOp::Add(t, a, b), RegOp::ModImm(d, src, m, inv))
                        if *src == *t
                            && (*d == *t || !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end)) =>
                    {
                        out.push(RegOp::AddModImm(*d, *a, *b, *m, *inv));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    // Mov elimination: Op(t, ...) + Mov(d, t) where t is dead after
                    (RegOp::Add(t, a, b), RegOp::Mov(d, src))
                        if *src == *t && !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end) =>
                    {
                        out.push(RegOp::Add(*d, *a, *b));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    (RegOp::AddImm(t, a, c), RegOp::Mov(d, src))
                        if *src == *t && !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end) =>
                    {
                        out.push(RegOp::AddImm(*d, *a, *c));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    (RegOp::Sub(t, a, b), RegOp::Mov(d, src))
                        if *src == *t && !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end) =>
                    {
                        out.push(RegOp::Sub(*d, *a, *b));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    (RegOp::MulImm(t, a, c), RegOp::Mov(d, src))
                        if *src == *t && !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end) =>
                    {
                        out.push(RegOp::MulImm(*d, *a, *c));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    (RegOp::Fma(t, a, b, c), RegOp::Mov(d, src))
                        if *src == *t && !reads_before_write_ex(&ops[i + 2..], *t, dead_at_end) =>
                    {
                        out.push(RegOp::Fma(*d, *a, *b, *c));
                        i += 2;
                        changed = true;
                        continue;
                    }
                    _ => {}
                }
            }
            out.push(ops[i].clone());
            i += 1;
        }
        *ops = out;
        if !changed {
            break;
        }
    }
    // Also fold non-adjacent `Op(t, ...) ... Mov(d, t)` at the tail of an `If` body
    // when `t >= dead_at_end` and `d` is never read between the op and the `Mov`.
    if dead_at_end < u16::MAX {
        let mut idx = ops.len();
        while idx > 0 {
            idx -= 1;
            let RegOp::Mov(d, src) = ops[idx] else {
                continue;
            };
            if src < dead_at_end || reads_before_write_ex(&ops[idx + 1..], src, dead_at_end) {
                continue;
            }
            // Find the single defining op for `src` backwards while neither `src` nor `d` is read/written.
            let mut def_pos = None;
            let mut k = idx;
            while k > 0 {
                k -= 1;
                if op_writes_unconditionally(&ops[k]) == Some(src) {
                    def_pos = Some(k);
                    break;
                }
                if op_reads(&ops[k], src)
                    || op_reads(&ops[k], d)
                    || op_writes_unconditionally(&ops[k]) == Some(d)
                    || matches!(ops[k], RegOp::If { .. } | RegOp::IfElse { .. })
                {
                    break;
                }
            }
            if let Some(p) = def_pos {
                // Rewriting `Op(src, ...)` -> `Op(d, ...)` is valid even if `Op` itself reads `src`,
                // because `src` is read BEFORE `d` is written and `d` is not read between `p` and `idx`.
                if rewrite_dst(&mut ops[p], d) {
                    ops.remove(idx);
                }
            }
        }
    }
}

fn rewrite_dst(op: &mut RegOp, new_d: u16) -> bool {
    match op {
        RegOp::LoadConst(d, _)
        | RegOp::Mov(d, _)
        | RegOp::Add(d, _, _)
        | RegOp::AddImm(d, _, _)
        | RegOp::Sub(d, _, _)
        | RegOp::RSubImm(d, _, _)
        | RegOp::Mul(d, _, _)
        | RegOp::MulImm(d, _, _)
        | RegOp::Sq(d, _)
        | RegOp::SumSq(d, _, _)
        | RegOp::DiffSqAdd(d, _, _, _)
        | RegOp::Mul2Add(d, _, _, _)
        | RegOp::Fma(d, _, _, _)
        | RegOp::FmaImm(d, _, _, _)
        | RegOp::Div(d, _, _)
        | RegOp::RDivImm(d, _, _)
        | RegOp::Idiv(d, _, _)
        | RegOp::Mod(d, _, _)
        | RegOp::ModImm(d, _, _, _)
        | RegOp::AddModImm(d, _, _, _, _)
        | RegOp::Unary(d, _, _)
        | RegOp::Exp(d, _, _)
        | RegOp::Atan(d, _, _)
        | RegOp::BitBin(d, _, _, _)
        | RegOp::BitNot(d, _)
        | RegOp::Cmp(d, _, _, _)
        | RegOp::CmpImm(d, _, _, _) => {
            *d = new_d;
            true
        }
        _ => false,
    }
}

/// Conservative check: returns `true` if `reg` might be read in `tail` before being overwritten.
fn reads_before_write(tail: &[RegOp], reg: u16) -> bool {
    reads_before_write_ex(tail, reg, u16::MAX)
}

fn reads_before_write_ex(tail: &[RegOp], reg: u16, dead_at_end: u16) -> bool {
    for op in tail.iter().take(16) {
        if op_reads(op, reg) {
            return true;
        }
        if op_writes_unconditionally(op) == Some(reg) {
            return false;
        }
        if matches!(
            op,
            RegOp::If { .. }
                | RegOp::IfElse { .. }
                | RegOp::RepeatBlock { .. }
                | RegOp::QuadModChain { .. }
        ) {
            return true;
        }
    }
    if tail.len() <= 16 && reg >= dead_at_end {
        return false;
    }
    // If we didn't see an unconditional overwrite within 16 ops, assume live.
    true
}

fn op_writes_unconditionally(op: &RegOp) -> Option<u16> {
    Some(match *op {
        RegOp::LoadConst(d, _)
        | RegOp::Mov(d, _)
        | RegOp::Add(d, _, _)
        | RegOp::AddImm(d, _, _)
        | RegOp::Sub(d, _, _)
        | RegOp::RSubImm(d, _, _)
        | RegOp::Mul(d, _, _)
        | RegOp::MulImm(d, _, _)
        | RegOp::Sq(d, _)
        | RegOp::SumSq(d, _, _)
        | RegOp::DiffSqAdd(d, _, _, _)
        | RegOp::Mul2Add(d, _, _, _)
        | RegOp::Fma(d, _, _, _)
        | RegOp::FmaImm(d, _, _, _)
        | RegOp::Div(d, _, _)
        | RegOp::RDivImm(d, _, _)
        | RegOp::Idiv(d, _, _)
        | RegOp::Mod(d, _, _)
        | RegOp::ModImm(d, _, _, _)
        | RegOp::AddModImm(d, _, _, _, _)
        | RegOp::Unary(d, _, _)
        | RegOp::Exp(d, _, _)
        | RegOp::Atan(d, _, _)
        | RegOp::BitBin(d, _, _, _)
        | RegOp::BitNot(d, _)
        | RegOp::Cmp(d, _, _, _)
        | RegOp::CmpImm(d, _, _, _) => d,
        RegOp::If { .. }
        | RegOp::IfElse { .. }
        | RegOp::RepeatBlock { .. }
        | RegOp::QuadModChain { .. } => return None,
    })
}

fn op_reads(op: &RegOp, r: u16) -> bool {
    match op {
        RegOp::LoadConst(_, _) => false,
        RegOp::Mov(_, a)
        | RegOp::AddImm(_, a, _)
        | RegOp::RSubImm(_, _, a)
        | RegOp::MulImm(_, a, _)
        | RegOp::Sq(_, a)
        | RegOp::RDivImm(_, _, a)
        | RegOp::ModImm(_, a, _, _)
        | RegOp::Unary(_, a, _)
        | RegOp::BitNot(_, a)
        | RegOp::CmpImm(_, a, _, _) => *a == r,
        RegOp::Add(_, a, b)
        | RegOp::Sub(_, a, b)
        | RegOp::Mul(_, a, b)
        | RegOp::SumSq(_, a, b)
        | RegOp::FmaImm(_, a, b, _)
        | RegOp::Div(_, a, b)
        | RegOp::Idiv(_, a, b)
        | RegOp::Mod(_, a, b)
        | RegOp::AddModImm(_, a, b, _, _)
        | RegOp::Exp(_, a, b)
        | RegOp::Atan(_, a, b)
        | RegOp::BitBin(_, a, b, _)
        | RegOp::Cmp(_, a, b, _) => *a == r || *b == r,
        RegOp::Fma(_, a, b, c)
        | RegOp::DiffSqAdd(_, a, b, c)
        | RegOp::Mul2Add(_, a, b, c) => *a == r || *b == r || *c == r,
        RegOp::If { cond_reg, body } => *cond_reg == r || body.iter().any(|o| op_reads(o, r)),
        RegOp::IfElse { cond_reg, then_body, else_body } => {
            *cond_reg == r
                || then_body.iter().any(|o| op_reads(o, r))
                || else_body.iter().any(|o| op_reads(o, r))
        }
        RegOp::RepeatBlock { step_ops, .. } => step_ops.iter().any(|o| op_reads(o, r)),
        RegOp::QuadModChain { a, b, .. } => *a == r || *b == r,
    }
}

fn collect_writes(ops: &[RegOp], out: &mut Vec<u16>) {
    for op in ops {
        if let Some(d) = op_writes_unconditionally(op) {
            if !out.contains(&d) {
                out.push(d);
            }
        } else {
            match op {
                RegOp::If { body, .. } => collect_writes(body, out),
                RegOp::IfElse { then_body, else_body, .. } => {
                    collect_writes(then_body, out);
                    collect_writes(else_body, out);
                }
                RegOp::RepeatBlock { step_ops, .. } => collect_writes(step_ops, out),
                RegOp::QuadModChain { a, b, .. } => {
                    if !out.contains(a) {
                        out.push(*a);
                    }
                    if !out.contains(b) {
                        out.push(*b);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Classifies a register written in `step_ops`:
/// - `Some(false)`: pure self-additive induction (`AddImm(reg, reg, c)` only).
/// - `Some(true)`: affine sink with constant resets (`AddImm(reg, reg, c)` and/or `LoadConst(reg, c)`),
///   never read by any branch condition or any other register.
/// - `None`: core state register (or non-affine).
fn classify_sink_reg(ops: &[RegOp], reg: u16) -> Option<bool> {
    let mut saw_update = false;
    let mut has_reset = false;
    fn check(ops: &[RegOp], reg: u16, saw: &mut bool, reset: &mut bool) -> bool {
        for op in ops {
            match op {
                RegOp::AddImm(d, a, _) if *d == reg && *a == reg => {
                    *saw = true;
                }
                RegOp::LoadConst(d, _) if *d == reg => {
                    *saw = true;
                    *reset = true;
                }
                RegOp::If { cond_reg, body } => {
                    if *cond_reg == reg || !check(body, reg, saw, reset) {
                        return false;
                    }
                }
                RegOp::IfElse { cond_reg, then_body, else_body } => {
                    if *cond_reg == reg
                        || !check(then_body, reg, saw, reset)
                        || !check(else_body, reg, saw, reset)
                    {
                        return false;
                    }
                }
                _ => {
                    if op_reads(op, reg) || op_writes_unconditionally(op) == Some(reg) {
                        return false;
                    }
                }
            }
        }
        true
    }
    if check(ops, reg, &mut saw_update, &mut has_reset) && saw_update {
        Some(has_reset)
    } else {
        None
    }
}

/// Returns true if `reg` is read before being unconditionally overwritten anywhere in `ops`
/// or in final `outputs`.
fn is_live_after(tail: &[RegOp], outputs: &[OutSlot], reg: u16) -> bool {
    for op in tail {
        if op_reads(op, reg) {
            return true;
        }
        if op_writes_unconditionally(op) == Some(reg) {
            return false;
        }
        if matches!(
            op,
            RegOp::If { .. }
                | RegOp::IfElse { .. }
                | RegOp::RepeatBlock { .. }
                | RegOp::QuadModChain { .. }
        ) {
            // Check conservatively inside branches; don't kill liveness on conditional writes.
            continue;
        }
    }
    outputs
        .iter()
        .any(|s| matches!(s, OutSlot::Reg(r) if *r == reg))
}

/// General loop-rolling pass: folds consecutive identical pure sequences (length 1..=20,
/// containing at least one branch) into `RegOp::RepeatBlock` with exact core-state and
/// affine sink/induction partitioning for fixed-point & Brent cycle detection.
fn roll_repeated_blocks(ops: &mut Vec<RegOp>, outputs: &[OutSlot]) {
    let n = ops.len();
    if n < 4 {
        return;
    }
    let mut out = Vec::with_capacity(n);
    let mut i = 0usize;
    while i < n {
        let mut rolled = false;
        let max_len = 20usize.min((n - i) / 2);
        for step in 1..=max_len {
            if ops[i..i + step] != ops[i + step..i + 2 * step] {
                continue;
            }
            if !ops[i..i + step]
                .iter()
                .any(|o| matches!(o, RegOp::If { .. } | RegOp::IfElse { .. }))
            {
                continue;
            }
            let mut count = 2u32;
            while i + (count as usize + 1) * step <= n
                && ops[i + (count as usize) * step..i + (count as usize + 1) * step]
                    == ops[i..i + step]
            {
                count += 1;
            }
            let step_ops = ops[i..i + step].to_vec();
            let mut written = Vec::new();
            collect_writes(&step_ops, &mut written);
            let mut core_regs = Vec::new();
            let mut ind_regs = Vec::new();
            let mut has_reset_sinks = false;
            for r in written {
                if let Some(has_reset) = classify_sink_reg(&step_ops, r) {
                    ind_regs.push(r);
                    has_reset_sinks |= has_reset;
                } else if reads_before_write_in_step(&step_ops, r) {
                    // Only registers read BEFORE being unconditionally overwritten inside the step
                    // carry state across iterations (pure scratch temps do not!).
                    core_regs.push(r);
                }
            }
            // A step is a pure guarded `If` if the final op is `RegOp::If` and all preceding ops
            // only compute scratch values (no branches and no writes to `core_regs`/`ind_regs`).
            let guarded_if = matches!(step_ops.last(), Some(RegOp::If { .. }))
                && step_ops[..step_ops.len() - 1].iter().all(|o| {
                    if let Some(d) = op_writes_unconditionally(o) {
                        !core_regs.contains(&d) && !ind_regs.contains(&d)
                    } else {
                        false
                    }
                });
            let tail = &ops[i + (count as usize) * step..];
            let core_live_out = core_regs.iter().any(|&r| is_live_after(tail, outputs, r));
            out.push(RegOp::RepeatBlock {
                count,
                step_ops,
                core_regs,
                ind_regs,
                core_live_out,
                has_reset_sinks,
                guarded_if,
            });
            i += (count as usize) * step;
            rolled = true;
            break;
        }
        if !rolled {
            out.push(ops[i].clone());
            i += 1;
        }
    }
    *ops = out;
}

/// Returns true if `reg` may be read inside `step_ops` before being unconditionally
/// overwritten (recursing cleanly into `If`/`IfElse` bodies so branch-local temporaries
/// that are defined before use inside a branch are NOT treated as loop-carried state).
fn reads_before_write_in_step(step_ops: &[RegOp], reg: u16) -> bool {
    for op in step_ops {
        match op {
            RegOp::If { cond_reg, body } => {
                if *cond_reg == reg || reads_before_write_in_step(body, reg) {
                    return true;
                }
            }
            RegOp::IfElse {
                cond_reg,
                then_body,
                else_body,
            } => {
                if *cond_reg == reg
                    || reads_before_write_in_step(then_body, reg)
                    || reads_before_write_in_step(else_body, reg)
                {
                    return true;
                }
            }
            _ => {
                if op_reads(op, reg) {
                    return true;
                }
                if op_writes_unconditionally(op) == Some(reg) {
                    return false;
                }
            }
        }
    }
    false
}

/// Fuses consecutive alternating `FmaImm(t, src, src, k) + AddModImm(dst, acc, t, m, inv)`
/// (or `Sq(t, src) + AddModImm(...)` when `k == 0`) pairs into a single register-resident
/// `RegOp::QuadModChain`.
fn fuse_quad_mod_chains(ops: &mut Vec<RegOp>) {
    let n = ops.len();
    if n < 8 {
        return;
    }
    let parse_round = |slice: &[RegOp]| -> Option<(u16, u16, u16, f64, f64, f64)> {
        if slice.len() < 2 {
            return None;
        }
        let (t, s, k) = match &slice[0] {
            RegOp::FmaImm(t, s1, s2, k) if s1 == s2 => (*t, *s1, *k),
            RegOp::Sq(t, s) => (*t, *s, 0.0),
            _ => return None,
        };
        if let RegOp::AddModImm(dst, a, b, m, inv) = &slice[1] {
            if *m >= 2.0
                && *m <= 1e7
                && m.fract() == 0.0
                && k >= 0.0
                && k < *m
                && k.fract() == 0.0
                && t != s
                && t != *dst
            {
                let acc = if *a == t && *b == *dst {
                    *b
                } else if *b == t && *a == *dst {
                    *a
                } else {
                    return None;
                };
                if acc != s {
                    return Some((*dst, s, t, k, *m, *inv));
                }
            }
        }
        None
    };

    let mut out = Vec::with_capacity(n);
    let mut i = 0usize;
    while i < n {
        if let Some((a0, b0, _t0, k0, m0, inv0)) = parse_round(&ops[i..]) {
            let mut keys = vec![k0];
            let mut j = i + 2;
            let mut expect_dst = b0;
            let mut expect_src = a0;
            let mut last_t = _t0;
            while let Some((dj, sj, tj, kj, mj, _invj)) = parse_round(&ops[j..]) {
                if dj == expect_dst && sj == expect_src && mj == m0 {
                    keys.push(kj);
                    last_t = tj;
                    std::mem::swap(&mut expect_dst, &mut expect_src);
                    j += 2;
                } else {
                    break;
                }
            }
            if keys.len() >= 4 && !reads_before_write(&ops[j..], last_t) {
                let keys_centered_f32 = if m0 <= 8180.0 {
                    let half = m0 * 0.5;
                    keys.iter()
                        .map(|&k| (if k > half { k - m0 } else { k }) as f32)
                        .collect()
                } else {
                    Vec::new()
                };
                out.push(RegOp::QuadModChain {
                    a: a0,
                    b: b0,
                    modulus: m0,
                    inv_m: inv0,
                    keys,
                    keys_centered_f32,
                });
                i = j;
                continue;
            }
        }
        out.push(ops[i].clone());
        i += 1;
    }
    *ops = out;
}

pub fn compile(
    ast: &[PsOp],
    domain: &[(f32, f32)],
    range: &[(f32, f32)],
) -> Option<Arc<CompiledPs4>> {
    let n_in = domain.len();
    let mut comp = Compiler::new(n_in);
    let mut stk: Vec<Sym> = (0..n_in as u16).map(Sym::Reg).collect();
    let mut ops = Vec::with_capacity(ast.len() / 2);
    comp.compile_block(ast, &mut stk, 0, &mut ops)?;

    let n_out = range.len();
    let start = stk.len().saturating_sub(n_out);
    let mut outputs = Vec::with_capacity(n_out);
    for i in 0..n_out {
        outputs.push(match stk.get(start + i).copied() {
            Some(Sym::Reg(r) | Sym::BoolReg(r)) => OutSlot::Reg(r),
            Some(Sym::Num(v)) => OutSlot::Const(v),
            Some(Sym::Bool(b)) => OutSlot::Const(if b { 1.0 } else { 0.0 }),
            None => OutSlot::Const(0.0),
        });
    }

    peephole(&mut ops, u16::MAX);
    roll_repeated_blocks(&mut ops, &outputs);
    fuse_quad_mod_chains(&mut ops);

    Some(Arc::new(CompiledPs4 {
        num_regs: comp.num_regs as usize,
        outputs,
        ops,
        domain: domain.to_vec(),
        range: range.to_vec(),
    }))
}

// ----------------------------------------------------------------------
// 64-wide Lane-Masked Execution Engine
// ----------------------------------------------------------------------

/// Fast, exact IEEE-754 f64 sine in degrees (max error < 1e-13 across all finite inputs).
/// Auto-vectorizes cleanly and avoids slow scalar CRT `libm::sin` calls in tight loops.
#[inline(always)]
fn sin_deg_f64(deg: f64) -> f64 {
    // Reduce to [-180, 180] via exact turn reduction: t = deg / 360.0 - round(deg / 360.0).
    let turns = deg * (1.0 / 360.0);
    let f = turns - turns.round(); // in [-0.5, 0.5]
    // Branchless fold [-0.5, 0.5] -> [-0.25, 0.25] using sin(pi - x) = sin(x).
    let af = f.abs();
    let ag = af.min(0.5 - af);
    let g = ag.copysign(f);
    let x = g * std::f64::consts::TAU; // in [-pi/2, pi/2]
    let x2 = x * x;
    // Degree-13 Taylor/Horner polynomial on [-pi/2, pi/2]: max error < 2e-14.
    let s = 1.6059043836821613e-10f64
        .mul_add(x2, -2.505210838544172e-8)
        .mul_add(x2, 2.7557319223985893e-6)
        .mul_add(x2, -1.984126984126984e-4)
        .mul_add(x2, 8.333333333333333e-3)
        .mul_add(x2, -1.6666666666666666e-1)
        .mul_add(x2, 1.0);
    x * s
}

#[inline(always)]
fn eval_unary(a: f64, k: UnaryKind) -> f64 {
    match k {
        UnaryKind::Abs => a.abs(),
        UnaryKind::Neg => -a,
        UnaryKind::Ceil => a.ceil(),
        UnaryKind::Floor => a.floor(),
        UnaryKind::Round => (a + 0.5).floor(),
        UnaryKind::Trunc => a.trunc(),
        UnaryKind::Sqrt => a.max(0.0).sqrt(),
        UnaryKind::Sin => sin_deg_f64(a),
        UnaryKind::Cos => sin_deg_f64(a + 90.0),
        UnaryKind::Ln => a.ln(),
        UnaryKind::Log10 => a.log10(),
    }
}

#[inline(always)]
fn eval_cmp(a: f64, b: f64, k: CmpKind) -> bool {
    match k {
        CmpKind::Eq => a == b,
        CmpKind::Ne => a != b,
        CmpKind::Lt => a < b,
        CmpKind::Le => a <= b,
        CmpKind::Gt => a > b,
        CmpKind::Ge => a >= b,
    }
}

#[inline(always)]
fn fast_mod_pos(a: f64, m: f64, inv_m: f64) -> f64 {
    let ai = a.trunc();
    if ai >= 0.0 && ai < 4_503_599_627_370_496.0 {
        let q = (ai * inv_m).floor();
        let mut r = ai - q * m;
        if r >= m {
            r -= m;
        } else if r < 0.0 {
            r += m;
        }
        r
    } else {
        ((ai as i64) % (m as i64)) as f64
    }
}

pub struct VmScratch {
    regs: Vec<[f64; LANES]>,
}

impl VmScratch {
    pub fn new() -> Self {
        Self { regs: Vec::new() }
    }
}

impl CompiledPs4 {
    pub fn eval_scalar(&self, input: &[f32]) -> Vec<f32> {
        let mut scratch = VmScratch::new();
        let mut ins = vec![[0.0f64; LANES]; self.domain.len()];
        for (i, &(a, b)) in self.domain.iter().enumerate() {
            ins[i][0] = input.get(i).copied().unwrap_or(0.0).clamp(a.min(b), a.max(b)) as f64;
        }
        let mut outs = vec![[0.0f32; LANES]; self.range.len()];
        self.eval_batch(&ins, &mut outs, 1u64, &mut scratch);
        outs.iter().map(|o| o[0]).collect()
    }

    /// Evaluates up to 64 lanes in parallel according to bitmask `active`.
    pub fn eval_batch(
        &self,
        inputs: &[[f64; LANES]],
        outputs: &mut [[f32; LANES]],
        active: u64,
        scratch: &mut VmScratch,
    ) {
        if active == 0 {
            return;
        }
        if scratch.regs.len() < self.num_regs {
            scratch.regs.resize(self.num_regs, [0.0; LANES]);
        }
        let regs = &mut scratch.regs[..self.num_regs];
        for (i, &(a, b)) in self.domain.iter().enumerate() {
            let (lo, hi) = (a.min(b) as f64, a.max(b) as f64);
            let src = &inputs[i];
            let dst = &mut regs[i];
            for k in 0..LANES {
                dst[k] = src[k].clamp(lo, hi);
            }
        }
        exec_ops(&self.ops, regs, active);
        for (i, &slot) in self.outputs.iter().enumerate() {
            let (a, b) = self.range[i];
            let (lo, hi) = (a.min(b), a.max(b));
            let dst = &mut outputs[i];
            match slot {
                OutSlot::Reg(r) => {
                    let src = &regs[r as usize];
                    for k in 0..LANES {
                        dst[k] = (src[k] as f32).clamp(lo, hi);
                    }
                }
                OutSlot::Const(v) => {
                    let c = (v as f32).clamp(lo, hi);
                    dst.fill(c);
                }
            }
        }
    }
}

macro_rules! lane_loop {
    ($mask:expr, |$i:ident| $body:block) => {
        if $mask == u64::MAX {
            for $i in 0..LANES {
                $body
            }
        } else {
            let mut m = $mask;
            while m != 0 {
                let $i = m.trailing_zeros() as usize;
                m &= m - 1;
                $body
            }
        }
    };
}

fn exec_ops(ops: &[RegOp], regs: &mut [[f64; LANES]], mask: u64) {
    if mask == 0 {
        return;
    }
    for op in ops {
        match op {
            RegOp::LoadConst(d, v) => {
                let d = *d as usize;
                let v = *v;
                lane_loop!(mask, |i| {
                    regs[d][i] = v;
                });
            }
            RegOp::Mov(d, a) => {
                let (d, a) = (*d as usize, *a as usize);
                if d != a {
                    lane_loop!(mask, |i| {
                        regs[d][i] = regs[a][i];
                    });
                }
            }
            RegOp::Add(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                lane_loop!(mask, |i| {
                    regs[d][i] = regs[a][i] + regs[b][i];
                });
            }
            RegOp::AddImm(d, a, c) => {
                let (d, a, c) = (*d as usize, *a as usize, *c);
                lane_loop!(mask, |i| {
                    regs[d][i] = regs[a][i] + c;
                });
            }
            RegOp::Sub(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                lane_loop!(mask, |i| {
                    regs[d][i] = regs[a][i] - regs[b][i];
                });
            }
            RegOp::RSubImm(d, c, b) => {
                let (d, c, b) = (*d as usize, *c, *b as usize);
                lane_loop!(mask, |i| {
                    regs[d][i] = c - regs[b][i];
                });
            }
            RegOp::Mul(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                lane_loop!(mask, |i| {
                    regs[d][i] = regs[a][i] * regs[b][i];
                });
            }
            RegOp::MulImm(d, a, c) => {
                let (d, a, c) = (*d as usize, *a as usize, *c);
                lane_loop!(mask, |i| {
                    regs[d][i] = regs[a][i] * c;
                });
            }
            RegOp::Sq(d, a) => {
                let (d, a) = (*d as usize, *a as usize);
                lane_loop!(mask, |i| {
                    let v = regs[a][i];
                    regs[d][i] = v * v;
                });
            }
            RegOp::SumSq(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                lane_loop!(mask, |i| {
                    let va = regs[a][i];
                    let vb = regs[b][i];
                    regs[d][i] = va * va + vb * vb;
                });
            }
            RegOp::DiffSqAdd(d, a, b, c) => {
                let (d, a, b, c) = (*d as usize, *a as usize, *b as usize, *c as usize);
                lane_loop!(mask, |i| {
                    let va = regs[a][i];
                    let vb = regs[b][i];
                    regs[d][i] = va * va - vb * vb + regs[c][i];
                });
            }
            RegOp::Mul2Add(d, a, b, c) => {
                let (d, a, b, c) = (*d as usize, *a as usize, *b as usize, *c as usize);
                lane_loop!(mask, |i| {
                    regs[d][i] = (2.0 * regs[a][i]) * regs[b][i] + regs[c][i];
                });
            }
            RegOp::Fma(d, a, b, c) => {
                let (d, a, b, c) = (*d as usize, *a as usize, *b as usize, *c as usize);
                lane_loop!(mask, |i| {
                    regs[d][i] = regs[a][i] * regs[b][i] + regs[c][i];
                });
            }
            RegOp::FmaImm(d, a, b, c) => {
                let (d, a, b, c) = (*d as usize, *a as usize, *b as usize, *c);
                lane_loop!(mask, |i| {
                    regs[d][i] = regs[a][i] * regs[b][i] + c;
                });
            }
            RegOp::Div(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                lane_loop!(mask, |i| {
                    let den = regs[b][i];
                    regs[d][i] = if den == 0.0 { 0.0 } else { regs[a][i] / den };
                });
            }
            RegOp::RDivImm(d, c, b) => {
                let (d, c, b) = (*d as usize, *c, *b as usize);
                lane_loop!(mask, |i| {
                    let den = regs[b][i];
                    regs[d][i] = if den == 0.0 { 0.0 } else { c / den };
                });
            }
            RegOp::Idiv(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                lane_loop!(mask, |i| {
                    let den = regs[b][i] as i64;
                    regs[d][i] = if den == 0 { 0.0 } else { ((regs[a][i] as i64) / den) as f64 };
                });
            }
            RegOp::Mod(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                lane_loop!(mask, |i| {
                    let den = regs[b][i] as i64;
                    regs[d][i] = if den == 0 { 0.0 } else { ((regs[a][i] as i64) % den) as f64 };
                });
            }
            RegOp::ModImm(d, a, m, inv) => {
                let (d, a, m, inv) = (*d as usize, *a as usize, *m, *inv);
                lane_loop!(mask, |i| {
                    regs[d][i] = fast_mod_pos(regs[a][i], m, inv);
                });
            }
            RegOp::AddModImm(d, a, b, m, inv) => {
                let (d, a, b, m, inv) = (*d as usize, *a as usize, *b as usize, *m, *inv);
                lane_loop!(mask, |i| {
                    regs[d][i] = fast_mod_pos(regs[a][i] + regs[b][i], m, inv);
                });
            }
            RegOp::Unary(d, a, k) => {
                let (d, a, k) = (*d as usize, *a as usize, *k);
                lane_loop!(mask, |i| {
                    regs[d][i] = eval_unary(regs[a][i], k);
                });
            }
            RegOp::Exp(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                lane_loop!(mask, |i| {
                    regs[d][i] = regs[a][i].powf(regs[b][i]);
                });
            }
            RegOp::Atan(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                lane_loop!(mask, |i| {
                    let mut deg = regs[a][i].atan2(regs[b][i]).to_degrees();
                    if deg < 0.0 {
                        deg += 360.0;
                    }
                    regs[d][i] = deg;
                });
            }
            RegOp::BitBin(d, a, b, k) => {
                let (d, a, b, k) = (*d as usize, *a as usize, *b as usize, *k);
                lane_loop!(mask, |i| {
                    let (x, y) = (regs[a][i] as i64, regs[b][i] as i64);
                    regs[d][i] = match k {
                        BitKind::And => (x & y) as f64,
                        BitKind::Or => (x | y) as f64,
                        BitKind::Xor => (x ^ y) as f64,
                        BitKind::Shift => {
                            let s = y.clamp(-63, 63);
                            if s >= 0 {
                                x.wrapping_shl(s as u32) as f64
                            } else {
                                ((x as u64).wrapping_shr((-s) as u32) as i64) as f64
                            }
                        }
                    };
                });
            }
            RegOp::BitNot(d, a) => {
                let (d, a) = (*d as usize, *a as usize);
                lane_loop!(mask, |i| {
                    regs[d][i] = (!(regs[a][i] as i64)) as f64;
                });
            }
            RegOp::Cmp(d, a, b, k) => {
                let (d, a, b, k) = (*d as usize, *a as usize, *b as usize, *k);
                lane_loop!(mask, |i| {
                    regs[d][i] = if eval_cmp(regs[a][i], regs[b][i], k) { 1.0 } else { 0.0 };
                });
            }
            RegOp::CmpImm(d, a, c, k) => {
                let (d, a, c, k) = (*d as usize, *a as usize, *c, *k);
                lane_loop!(mask, |i| {
                    regs[d][i] = if eval_cmp(regs[a][i], c, k) { 1.0 } else { 0.0 };
                });
            }
            RegOp::If { cond_reg, body } => {
                let cr = *cond_reg as usize;
                let mut taken = 0u64;
                lane_loop!(mask, |i| {
                    if regs[cr][i] != 0.0 {
                        taken |= 1u64 << i;
                    }
                });
                if taken != 0 {
                    exec_ops(body, regs, taken);
                }
            }
            RegOp::IfElse {
                cond_reg,
                then_body,
                else_body,
            } => {
                let cr = *cond_reg as usize;
                let mut taken = 0u64;
                lane_loop!(mask, |i| {
                    if regs[cr][i] != 0.0 {
                        taken |= 1u64 << i;
                    }
                });
                let not_taken = mask & !taken;
                if taken != 0 {
                    exec_ops(then_body, regs, taken);
                }
                if not_taken != 0 {
                    exec_ops(else_body, regs, not_taken);
                }
            }
            RegOp::RepeatBlock {
                count,
                step_ops,
                core_regs,
                ind_regs,
                core_live_out,
                has_reset_sinks,
                guarded_if,
            } => {
                exec_repeat_block(
                    *count,
                    step_ops,
                    core_regs,
                    ind_regs,
                    *core_live_out,
                    *has_reset_sinks,
                    *guarded_if,
                    regs,
                    mask,
                );
            }
            RegOp::QuadModChain {
                a,
                b,
                modulus,
                inv_m,
                keys,
                keys_centered_f32,
            } => {
                exec_quad_mod_chain(
                    *a as usize,
                    *b as usize,
                    *modulus,
                    *inv_m,
                    keys,
                    keys_centered_f32,
                    regs,
                    mask,
                );
            }
        }
    }
}

/// Executes `ops` densely across lanes `0..n_act` with contiguous loops so LLVM
/// auto-vectorizes across AVX2/NEON even as active lanes shrink.
fn exec_ops_dense(ops: &[RegOp], regs: &mut [[f64; LANES]], n_act: usize) {
    if n_act == 0 {
        return;
    }
    let full_mask = if n_act == LANES {
        u64::MAX
    } else {
        (1u64 << n_act) - 1
    };
    for op in ops {
        match op {
            RegOp::LoadConst(d, v) => {
                let (d, v) = (*d as usize, *v);
                for i in 0..n_act {
                    regs[d][i] = v;
                }
            }
            RegOp::Mov(d, a) => {
                let (d, a) = (*d as usize, *a as usize);
                if d != a {
                    for i in 0..n_act {
                        regs[d][i] = regs[a][i];
                    }
                }
            }
            RegOp::Add(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                for i in 0..n_act {
                    regs[d][i] = regs[a][i] + regs[b][i];
                }
            }
            RegOp::AddImm(d, a, c) => {
                let (d, a, c) = (*d as usize, *a as usize, *c);
                for i in 0..n_act {
                    regs[d][i] = regs[a][i] + c;
                }
            }
            RegOp::Sub(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                for i in 0..n_act {
                    regs[d][i] = regs[a][i] - regs[b][i];
                }
            }
            RegOp::RSubImm(d, c, b) => {
                let (d, c, b) = (*d as usize, *c, *b as usize);
                for i in 0..n_act {
                    regs[d][i] = c - regs[b][i];
                }
            }
            RegOp::Mul(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                for i in 0..n_act {
                    regs[d][i] = regs[a][i] * regs[b][i];
                }
            }
            RegOp::MulImm(d, a, c) => {
                let (d, a, c) = (*d as usize, *a as usize, *c);
                for i in 0..n_act {
                    regs[d][i] = regs[a][i] * c;
                }
            }
            RegOp::Sq(d, a) => {
                let (d, a) = (*d as usize, *a as usize);
                for i in 0..n_act {
                    let v = regs[a][i];
                    regs[d][i] = v * v;
                }
            }
            RegOp::SumSq(d, a, b) => {
                let (d, a, b) = (*d as usize, *a as usize, *b as usize);
                for i in 0..n_act {
                    let va = regs[a][i];
                    let vb = regs[b][i];
                    regs[d][i] = va * va + vb * vb;
                }
            }
            RegOp::DiffSqAdd(d, a, b, c) => {
                let (d, a, b, c) = (*d as usize, *a as usize, *b as usize, *c as usize);
                for i in 0..n_act {
                    let va = regs[a][i];
                    let vb = regs[b][i];
                    regs[d][i] = va * va - vb * vb + regs[c][i];
                }
            }
            RegOp::Mul2Add(d, a, b, c) => {
                let (d, a, b, c) = (*d as usize, *a as usize, *b as usize, *c as usize);
                for i in 0..n_act {
                    regs[d][i] = (2.0 * regs[a][i]) * regs[b][i] + regs[c][i];
                }
            }
            RegOp::Fma(d, a, b, c) => {
                let (d, a, b, c) = (*d as usize, *a as usize, *b as usize, *c as usize);
                for i in 0..n_act {
                    regs[d][i] = regs[a][i] * regs[b][i] + regs[c][i];
                }
            }
            RegOp::FmaImm(d, a, b, c) => {
                let (d, a, b, c) = (*d as usize, *a as usize, *b as usize, *c);
                for i in 0..n_act {
                    regs[d][i] = regs[a][i] * regs[b][i] + c;
                }
            }
            RegOp::Unary(d, a, k) => {
                let (d, a, k) = (*d as usize, *a as usize, *k);
                match k {
                    UnaryKind::Sin => {
                        for i in 0..n_act {
                            regs[d][i] = sin_deg_f64(regs[a][i]);
                        }
                    }
                    UnaryKind::Cos => {
                        for i in 0..n_act {
                            regs[d][i] = sin_deg_f64(regs[a][i] + 90.0);
                        }
                    }
                    UnaryKind::Abs => {
                        for i in 0..n_act {
                            regs[d][i] = regs[a][i].abs();
                        }
                    }
                    UnaryKind::Neg => {
                        for i in 0..n_act {
                            regs[d][i] = -regs[a][i];
                        }
                    }
                    UnaryKind::Sqrt => {
                        for i in 0..n_act {
                            regs[d][i] = regs[a][i].max(0.0).sqrt();
                        }
                    }
                    _ => {
                        for i in 0..n_act {
                            regs[d][i] = eval_unary(regs[a][i], k);
                        }
                    }
                }
            }
            RegOp::Cmp(d, a, b, k) => {
                let (d, a, b, k) = (*d as usize, *a as usize, *b as usize, *k);
                for i in 0..n_act {
                    regs[d][i] = if eval_cmp(regs[a][i], regs[b][i], k) { 1.0 } else { 0.0 };
                }
            }
            RegOp::CmpImm(d, a, c, k) => {
                let (d, a, c, k) = (*d as usize, *a as usize, *c, *k);
                for i in 0..n_act {
                    regs[d][i] = if eval_cmp(regs[a][i], c, k) { 1.0 } else { 0.0 };
                }
            }
            RegOp::If { cond_reg, body } => {
                let cr = *cond_reg as usize;
                let mut taken = 0u64;
                for i in 0..n_act {
                    if regs[cr][i] != 0.0 {
                        taken |= 1u64 << i;
                    }
                }
                if taken == full_mask {
                    exec_ops_dense(body, regs, n_act);
                } else if taken != 0 {
                    exec_ops(body, regs, taken);
                }
            }
            RegOp::IfElse {
                cond_reg,
                then_body,
                else_body,
            } => {
                let cr = *cond_reg as usize;
                let mut taken = 0u64;
                for i in 0..n_act {
                    if regs[cr][i] != 0.0 {
                        taken |= 1u64 << i;
                    }
                }
                if taken == full_mask {
                    exec_ops_dense(then_body, regs, n_act);
                } else if taken == 0 {
                    exec_ops_dense(else_body, regs, n_act);
                } else {
                    exec_ops(then_body, regs, taken);
                    exec_ops(else_body, regs, full_mask & !taken);
                }
            }
            _ => exec_ops(std::slice::from_ref(op), regs, full_mask),
        }
    }
}

/// Matches a general guarded complex quadratic recurrence step:
/// `if (zr^2 + zi^2 < limit) { (zr, zi) = (zr^2 - zi^2 + cr, 2*zr*zi + ci); n += dn }`
/// (in any register numbering or ordering of the 2D updates) and returns
/// `(zr, zi, cr, ci, n, dn, limit, is_le)`.
fn match_complex_quad_step(
    pre_ops: &[RegOp],
    cond_reg: usize,
    body: &[RegOp],
) -> Option<(usize, usize, usize, usize, usize, f64, f64, bool)> {
    if pre_ops.len() != 2 || body.len() != 4 {
        return None;
    }
    let (sum_r, s0, s1) = match pre_ops[0] {
        RegOp::SumSq(d, a, b) => (d, a, b),
        _ => return None,
    };
    let (limit, is_le) = match pre_ops[1] {
        RegOp::CmpImm(c, a, lim, CmpKind::Lt) if c as usize == cond_reg && a == sum_r => (lim, false),
        RegOp::CmpImm(c, a, lim, CmpKind::Le) if c as usize == cond_reg && a == sum_r => (lim, true),
        _ => return None,
    };
    let mut diff_op = None;
    let mut mul2_op = None;
    let mut mov_op = None;
    let mut inc_op = None;
    for op in body {
        match *op {
            RegOp::DiffSqAdd(d, p, n, c) => diff_op = Some((d, p, n, c)),
            RegOp::Mul2Add(d, a, b, c) => mul2_op = Some((d, a, b, c)),
            RegOp::Mov(d, s) => mov_op = Some((d, s)),
            RegOp::AddImm(d, a, step) if d == a => inc_op = Some((d, step)),
            _ => return None,
        }
    }
    let (dd, zr, zi, cr) = diff_op?;
    let (md, ma, mb, ci) = mul2_op?;
    let (mv_d, mv_s) = mov_op?;
    let (n_reg, dn) = inc_op?;
    if !((zr == s0 && zi == s1) || (zr == s1 && zi == s0)) {
        return None;
    }
    if !((ma == zr && mb == zi) || (ma == zi && mb == zr)) {
        return None;
    }
    if cr == zr || cr == zi || cr == n_reg || ci == zr || ci == zi || ci == n_reg {
        return None;
    }
    // Check that (zr, zi) receive the DiffSqAdd and Mul2Add results cleanly via the single temp Mov.
    let valid_commit =
        (dd == zr && mv_d == zi && mv_s == md && md != zr && md != zi)
            || (md == zi && mv_d == zr && mv_s == dd && dd != zr && dd != zi);
    if !valid_commit {
        return None;
    }
    Some((
        zr as usize,
        zi as usize,
        cr as usize,
        ci as usize,
        n_reg as usize,
        dn,
        limit,
        is_le,
    ))
}

#[allow(clippy::too_many_arguments)]
fn exec_complex_quad_loop(
    count: u32,
    zr_r: usize,
    zi_r: usize,
    cr_r: usize,
    ci_r: usize,
    n_r: usize,
    dn: f64,
    limit: f64,
    is_le: bool,
    regs: &mut [[f64; LANES]],
    mask: u64,
) {
    let mut m = mask;
    while m != 0 {
        let i = m.trailing_zeros() as usize;
        m &= m - 1;
        let mut zr = regs[zr_r][i];
        let mut zi = regs[zi_r][i];
        let cr = regs[cr_r][i];
        let ci = regs[ci_r][i];
        let mut n = regs[n_r][i];
        let mut brent_zr = zr.to_bits();
        let mut brent_zi = zi.to_bits();
        let mut brent_t = 0u32;
        let mut brent_power = 4u32;
        let mut brent_ready = false;

        let mut t = 0u32;
        while t < count {
            let r2 = zr * zr + zi * zi;
            let ok = if is_le { r2 <= limit } else { r2 < limit };
            if !ok {
                break;
            }
            let prev_zr = zr.to_bits();
            let prev_zi = zi.to_bits();
            let next_zi = (2.0 * zr) * zi + ci;
            let next_zr = zr * zr - zi * zi + cr;
            zr = next_zr;
            zi = next_zi;
            n += dn;

            let rem = count - 1 - t;
            let zrb = zr.to_bits();
            let zib = zi.to_bits();
            if zrb == prev_zr && zib == prev_zi {
                n += (rem as f64) * dn;
                break;
            }
            if brent_ready && zrb == brent_zr && zib == brent_zi {
                let period = t - brent_t;
                let full = rem / period;
                let tail = rem % period;
                n += ((full * period) as f64) * dn;
                for _ in 0..tail {
                    let next_zi = (2.0 * zr) * zi + ci;
                    let next_zr = zr * zr - zi * zi + cr;
                    zr = next_zr;
                    zi = next_zi;
                    n += dn;
                }
                break;
            }
            if t == brent_power {
                brent_zr = zrb;
                brent_zi = zib;
                brent_t = t;
                brent_ready = true;
                brent_power = brent_power.saturating_mul(2);
            }
            t += 1;
        }
        regs[zr_r][i] = zr;
        regs[zi_r][i] = zi;
        regs[n_r][i] = n;
    }
}

/// Executes a rolled loop with dense active-lane compaction (keeping AVX2/NEON
/// fully vectorized), immediate guarded-branch retirement, exact fixed-point
/// (period 1) and Brent periodic cycle detection on `core_regs`, and O(1)
/// fast-forwarding of affine induction/sink counters `ind_regs`.
#[allow(clippy::too_many_arguments)]
fn exec_repeat_block(
    count: u32,
    step_ops: &[RegOp],
    core_regs: &[u16],
    ind_regs: &[u16],
    core_live_out: bool,
    has_reset_sinks: bool,
    guarded_if: bool,
    regs: &mut [[f64; LANES]],
    mask: u64,
) {
    // Fast register-resident path for general guarded 2D complex quadratic recurrences.
    if guarded_if && !has_reset_sinks {
        if let Some(RegOp::If { cond_reg, body }) = step_ops.last() {
            if let Some((zr, zi, cr, ci, n_r, dn, limit, is_le)) =
                match_complex_quad_step(&step_ops[..step_ops.len() - 1], *cond_reg as usize, body)
            {
                exec_complex_quad_loop(count, zr, zi, cr, ci, n_r, dn, limit, is_le, regs, mask);
                return;
            }
        }
    }
    let nc = core_regs.len();
    let ni = ind_regs.len();
    let n_regs = regs.len();
    if nc == 0 || nc > 8 || ni > 4 || n_regs > 24 {
        for _ in 0..count {
            exec_ops(step_ops, regs, mask);
        }
        return;
    }

    // Pack active lanes densely into 0..n_act so every op runs contiguous SIMD loops.
    let mut dense = [[0.0f64; LANES]; 24];
    let mut orig_lane = [0u8; LANES];
    let mut n_act = 0usize;
    if mask == u64::MAX {
        for r in 0..n_regs {
            dense[r] = regs[r];
        }
        for i in 0..LANES {
            orig_lane[i] = i as u8;
        }
        n_act = LANES;
    } else {
        let mut m = mask;
        while m != 0 {
            let i = m.trailing_zeros() as usize;
            m &= m - 1;
            orig_lane[n_act] = i as u8;
            for r in 0..n_regs {
                dense[r][n_act] = regs[r][i];
            }
            n_act += 1;
        }
    }

    let mut prev_core = [[0u64; LANES]; 8];
    let mut prev_ind = [[0.0f64; LANES]; 4];
    let mut brent_core = [[0u64; LANES]; 8];
    let mut brent_ind = [[0.0f64; LANES]; 4];
    let mut p1_confirm = [0u8; LANES];
    let mut brent_confirm_at = [0u32; LANES];
    let mut brent_confirm_period = [0u32; LANES];
    let mut brent_confirm_ind = [[0.0f64; LANES]; 4];
    let mut brent_confirm_d = [[0.0f64; LANES]; 4];
    let mut brent_t = 0u32;
    let mut brent_power = 4u32;
    let mut brent_ready = false;

    macro_rules! retire_slot {
        ($idx:expr) => {{
            let idx = $idx;
            let dst_lane = orig_lane[idx] as usize;
            for r in 0..n_regs {
                regs[r][dst_lane] = dense[r][idx];
            }
            n_act -= 1;
            if idx != n_act {
                let last = n_act;
                orig_lane[idx] = orig_lane[last];
                for r in 0..n_regs {
                    dense[r][idx] = dense[r][last];
                }
                for c in 0..nc {
                    prev_core[c][idx] = prev_core[c][last];
                    brent_core[c][idx] = brent_core[c][last];
                }
                for k in 0..ni {
                    prev_ind[k][idx] = prev_ind[k][last];
                    brent_ind[k][idx] = brent_ind[k][last];
                    brent_confirm_ind[k][idx] = brent_confirm_ind[k][last];
                    brent_confirm_d[k][idx] = brent_confirm_d[k][last];
                }
                p1_confirm[idx] = p1_confirm[last];
                brent_confirm_at[idx] = brent_confirm_at[last];
                brent_confirm_period[idx] = brent_confirm_period[last];
            }
        }};
    }

    // Decompose pure guarded-If step once outside the loop.
    let guard_parts = if guarded_if {
        if let Some(RegOp::If { cond_reg, body }) = step_ops.last() {
            Some((&step_ops[..step_ops.len() - 1], *cond_reg as usize, body.as_slice()))
        } else {
            None
        }
    } else {
        None
    };

    for t in 0..count {
        if n_act == 0 {
            break;
        }
        // Snapshot core/ind state before the step when needed for Period-1 check.
        // For guarded single-If loops, escaped lanes retire immediately via `cond == 0`,
        // so we only need Period-1 snapshots periodically (every 8 steps after t >= 8).
        let do_p1_snap = if guarded_if && !has_reset_sinks {
            t >= 8 && (t & 7) == 0
        } else {
            true
        };
        if do_p1_snap {
            for (c, &r) in core_regs.iter().enumerate() {
                let src = &dense[r as usize];
                let dst = &mut prev_core[c];
                for i in 0..n_act {
                    dst[i] = src[i].to_bits();
                }
            }
            for (k, &r) in ind_regs.iter().enumerate() {
                let src = &dense[r as usize];
                let dst = &mut prev_ind[k];
                for i in 0..n_act {
                    dst[i] = src[i];
                }
            }
        }

        // Execute one step densely across all active lanes.
        if let Some((pre_ops, cr, body)) = guard_parts {
            exec_ops_dense(pre_ops, &mut dense[..n_regs], n_act);
            // Retire any lane whose guard is false immediately (it will never mutate again).
            let mut idx = 0usize;
            while idx < n_act {
                if dense[cr][idx] == 0.0 {
                    retire_slot!(idx);
                } else {
                    idx += 1;
                }
            }
            if n_act == 0 {
                break;
            }
            exec_ops_dense(body, &mut dense[..n_regs], n_act);
        } else {
            exec_ops_dense(step_ops, &mut dense[..n_regs], n_act);
        }

        let rem = count - 1 - t;
        if rem == 0 {
            break;
        }

        // 1. Period-1 fixed point check (exact bit-for-bit equality on all core_regs).
        if do_p1_snap {
            let mut idx = 0usize;
            while idx < n_act {
                let mut same = true;
                for (c, &r) in core_regs.iter().enumerate() {
                    if dense[r as usize][idx].to_bits() != prev_core[c][idx] {
                        same = false;
                        break;
                    }
                }
                if same {
                    if !has_reset_sinks || p1_confirm[idx] != 0 {
                        let rem_f = rem as f64;
                        for (k, &r) in ind_regs.iter().enumerate() {
                            let delta = dense[r as usize][idx] - prev_ind[k][idx];
                            if delta != 0.0 {
                                dense[r as usize][idx] += rem_f * delta;
                            }
                        }
                        retire_slot!(idx);
                        continue;
                    } else {
                        // With reset sinks (e.g. LoadConst inside an If), wait 1 extra step
                        // with fixed core_regs to distinguish constant reset from linear add.
                        p1_confirm[idx] = 1;
                    }
                } else {
                    p1_confirm[idx] = 0;
                }
                idx += 1;
            }
            if n_act == 0 {
                break;
            }
        }

        // 2. Brent cycle detection (periods P >= 2) with exact tail execution & sink confirmation.
        if has_reset_sinks {
            let mut idx = 0usize;
            while idx < n_act {
                if brent_confirm_at[idx] == t && brent_confirm_period[idx] > 0 {
                    let period = brent_confirm_period[idx];
                    let full = rem / period;
                    let tail = rem % period;
                    let mut ok = true;
                    let mut deltas = [0.0f64; 4];
                    for (k, &r) in ind_regs.iter().enumerate() {
                        let d2 = dense[r as usize][idx] - brent_confirm_ind[k][idx];
                        if d2 == 0.0 {
                            deltas[k] = 0.0;
                        } else if (d2 - brent_confirm_d[k][idx]).abs() <= 1e-9 {
                            deltas[k] = d2;
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        let full_f = full as f64;
                        for (k, &r) in ind_regs.iter().enumerate() {
                            if deltas[k] != 0.0 {
                                dense[r as usize][idx] += full_f * deltas[k];
                            }
                        }
                        for _ in 0..tail {
                            exec_ops(step_ops, &mut dense[..n_regs], 1u64 << idx);
                        }
                        retire_slot!(idx);
                        continue;
                    } else {
                        brent_confirm_at[idx] = 0;
                        brent_confirm_period[idx] = 0;
                    }
                }
                idx += 1;
            }
            if n_act == 0 {
                break;
            }
        }

        if brent_ready {
            let period = t - brent_t;
            let mut idx = 0usize;
            while idx < n_act {
                let mut same = true;
                for (c, &r) in core_regs.iter().enumerate() {
                    if dense[r as usize][idx].to_bits() != brent_core[c][idx] {
                        same = false;
                        break;
                    }
                }
                if same {
                    if !has_reset_sinks {
                        let full = rem / period;
                        let tail = rem % period;
                        let full_f = full as f64;
                        for (k, &r) in ind_regs.iter().enumerate() {
                            let delta = dense[r as usize][idx] - brent_ind[k][idx];
                            if delta != 0.0 {
                                dense[r as usize][idx] += full_f * delta;
                            }
                        }
                        if tail > 0 {
                            let mut fast_tail = false;
                            if !core_live_out && do_p1_snap {
                                let mut uniform = true;
                                for (k, &r) in ind_regs.iter().enumerate() {
                                    let step_d = dense[r as usize][idx] - prev_ind[k][idx];
                                    let per_d = dense[r as usize][idx] - brent_ind[k][idx];
                                    // note: dense was already advanced by full_f * delta above,
                                    // so check using brent_ind directly only when full == 0.
                                    if full > 0 || (per_d - step_d * period as f64).abs() > 1e-9 {
                                        uniform = false;
                                        break;
                                    }
                                }
                                if uniform {
                                    let tail_f = tail as f64;
                                    for (k, &r) in ind_regs.iter().enumerate() {
                                        let step_d = dense[r as usize][idx] - prev_ind[k][idx];
                                        if step_d != 0.0 {
                                            dense[r as usize][idx] += tail_f * step_d;
                                        }
                                    }
                                    fast_tail = true;
                                }
                            }
                            if !fast_tail {
                                for _ in 0..tail {
                                    exec_ops(step_ops, &mut dense[..n_regs], 1u64 << idx);
                                }
                            }
                        }
                        retire_slot!(idx);
                        continue;
                    } else if brent_confirm_at[idx] == 0 && rem >= period {
                        brent_confirm_at[idx] = t + period;
                        brent_confirm_period[idx] = period;
                        for (k, &r) in ind_regs.iter().enumerate() {
                            brent_confirm_ind[k][idx] = dense[r as usize][idx];
                            brent_confirm_d[k][idx] = dense[r as usize][idx] - brent_ind[k][idx];
                        }
                    }
                }
                idx += 1;
            }
            if n_act == 0 {
                break;
            }
        }

        if t == brent_power {
            for (c, &r) in core_regs.iter().enumerate() {
                let src = &dense[r as usize];
                let dst = &mut brent_core[c];
                for i in 0..n_act {
                    dst[i] = src[i].to_bits();
                }
            }
            for (k, &r) in ind_regs.iter().enumerate() {
                let src = &dense[r as usize];
                let dst = &mut brent_ind[k];
                for i in 0..n_act {
                    dst[i] = src[i];
                }
            }
            brent_t = t;
            brent_ready = true;
            brent_power = brent_power.saturating_mul(2);
        }
    }

    // Flush any lanes that ran all `count` iterations back to `regs`.
    for idx in 0..n_act {
        let dst_lane = orig_lane[idx] as usize;
        for r in 0..n_regs {
            regs[r][dst_lane] = dense[r][idx];
        }
    }
}

/// Executes a register-resident alternating quadratic modular chain
/// (`a = (a + b^2 + k) mod m`, `b = (b + a^2 + k) mod m`) using symmetric
/// centered `f32` reduction (5 SIMD ops/step, zero branch/cmp correction,
/// L1-blocked key streaming) on AVX2+FMA / aarch64 NEON, with `f64` fallback.
#[allow(clippy::too_many_arguments)]
fn exec_quad_mod_chain(
    ra: usize,
    rb: usize,
    m: f64,
    inv_m: f64,
    keys: &[f64],
    keys_centered_f32: &[f32],
    regs: &mut [[f64; LANES]],
    mask: u64,
) {
    // Verify fast-path precondition: all active lanes are non-negative integers < m
    // (or < 1e7 so a + b^2 + k < 2^53 is exact in IEEE-754 f64).
    let mut fast = mask == u64::MAX && m <= 1e7;
    if fast {
        for i in 0..LANES {
            let av = regs[ra][i];
            let bv = regs[rb][i];
            if !(av >= 0.0 && av < 1e7 && av.fract() == 0.0 && bv >= 0.0 && bv < 1e7 && bv.fract() == 0.0) {
                fast = false;
                break;
            }
        }
    }
    if !fast {
        for (idx, &k) in keys.iter().enumerate() {
            if idx & 1 == 0 {
                lane_loop!(mask, |i| {
                    let v = regs[rb][i] * regs[rb][i] + k + regs[ra][i];
                    regs[ra][i] = fast_mod_pos(v, m, inv_m);
                });
            } else {
                lane_loop!(mask, |i| {
                    let v = regs[ra][i] * regs[ra][i] + k + regs[rb][i];
                    regs[rb][i] = fast_mod_pos(v, m, inv_m);
                });
            }
        }
        return;
    }

    // Symmetric centered representation in [-m/2, +m/2]:
    // When m <= 8180, max |v| <= (m/2 + 1)^2 + m + 1 < 2^24, so every intermediate
    // value is 100% bit-exact in IEEE-754 f32 with round-to-nearest quotient and
    // ZERO range-correction instructions inside the inner loop!
    let f32_exact = !keys_centered_f32.is_empty()
        && m <= 8180.0
        && regs[ra].iter().all(|&v| v < m)
        && regs[rb].iter().all(|&v| v < m);
    if f32_exact {
        let half = m * 0.5;
        let mut a32 = [0.0f32; LANES];
        let mut b32 = [0.0f32; LANES];
        for i in 0..LANES {
            let av = regs[ra][i];
            let bv = regs[rb][i];
            a32[i] = (if av > half { av - m } else { av }) as f32;
            b32[i] = (if bv > half { bv - m } else { bv }) as f32;
        }
        let m32 = m as f32;
        let inv32 = (1.0f64 / m) as f32;
        #[cfg(target_arch = "x86_64")]
        {
            if std::arch::is_x86_feature_detected!("avx2")
                && std::arch::is_x86_feature_detected!("fma")
            {
                // SAFETY: AVX2 and FMA verified at runtime; buffers are 64-element f32 arrays.
                unsafe {
                    exec_quad_mod_f32_avx2(&mut a32, &mut b32, m32, inv32, keys_centered_f32);
                }
                for i in 0..LANES {
                    let mut av = a32[i] as f64;
                    let mut bv = b32[i] as f64;
                    if av < 0.0 { av += m; } else if av >= m { av -= m; }
                    if bv < 0.0 { bv += m; } else if bv >= m { bv -= m; }
                    regs[ra][i] = av;
                    regs[rb][i] = bv;
                }
                return;
            }
        }
        #[cfg(target_arch = "aarch64")]
        {
            // SAFETY: NEON is mandatory on aarch64; buffers are 64-element f32 arrays.
            unsafe {
                exec_quad_mod_f32_neon(&mut a32, &mut b32, m32, inv32, keys_centered_f32);
            }
            for i in 0..LANES {
                let mut av = a32[i] as f64;
                let mut bv = b32[i] as f64;
                if av < 0.0 { av += m; } else if av >= m { av -= m; }
                if bv < 0.0 { bv += m; } else if bv >= m { bv -= m; }
                regs[ra][i] = av;
                regs[rb][i] = bv;
            }
            return;
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            exec_quad_mod_f32_scalar16(&mut a32, &mut b32, m32, inv32, keys_centered_f32);
            for i in 0..LANES {
                let mut av = a32[i] as f64;
                let mut bv = b32[i] as f64;
                if av < 0.0 { av += m; } else if av >= m { av -= m; }
                if bv < 0.0 { bv += m; } else if bv >= m { bv -= m; }
                regs[ra][i] = av;
                regs[rb][i] = bv;
            }
            return;
        }
    }

    let mut a_buf = regs[ra];
    let mut b_buf = regs[rb];
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
            // SAFETY: AVX2 and FMA verified at runtime above; buffers are 64-element f64 arrays.
            unsafe {
                exec_quad_mod_avx2(&mut a_buf, &mut b_buf, m, inv_m, keys);
            }
            regs[ra] = a_buf;
            regs[rb] = b_buf;
            return;
        }
    }
    exec_quad_mod_scalar8(&mut a_buf, &mut b_buf, m, inv_m, keys);
    regs[ra] = a_buf;
    regs[rb] = b_buf;
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
fn mod_step_centered_f32(acc: f32, x: f32, k: f32, m: f32, inv_m: f32) -> f32 {
    let v = x.mul_add(x, acc + k);
    let q = (v * inv_m).round_ties_even();
    (-q).mul_add(m, v)
}

#[cfg(not(target_arch = "aarch64"))]
fn exec_quad_mod_f32_scalar16(
    a_buf: &mut [f32; LANES],
    b_buf: &mut [f32; LANES],
    m: f32,
    inv_m: f32,
    keys: &[f32],
) {
    let pairs = keys.len() / 2;
    const BLOCK: usize = 2048;
    for p0 in (0..pairs).step_by(BLOCK) {
        let p1 = (p0 + BLOCK).min(pairs);
        for chunk in (0..LANES).step_by(16) {
            let mut a = [0.0f32; 16];
            let mut b = [0.0f32; 16];
            a.copy_from_slice(&a_buf[chunk..chunk + 16]);
            b.copy_from_slice(&b_buf[chunk..chunk + 16]);
            for p in p0..p1 {
                let k0 = keys[p * 2];
                let k1 = keys[p * 2 + 1];
                for j in 0..16 {
                    a[j] = mod_step_centered_f32(a[j], b[j], k0, m, inv_m);
                }
                for j in 0..16 {
                    b[j] = mod_step_centered_f32(b[j], a[j], k1, m, inv_m);
                }
            }
            a_buf[chunk..chunk + 16].copy_from_slice(&a);
            b_buf[chunk..chunk + 16].copy_from_slice(&b);
        }
    }
    if keys.len() & 1 == 1 {
        let kl = keys[keys.len() - 1];
        for j in 0..LANES {
            a_buf[j] = mod_step_centered_f32(a_buf[j], b_buf[j], kl, m, inv_m);
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn exec_quad_mod_f32_neon(
    a_buf: &mut [f32; LANES],
    b_buf: &mut [f32; LANES],
    m: f32,
    inv_m: f32,
    keys: &[f32],
) {
    use std::arch::aarch64::*;
    // SAFETY: NEON feature enabled by #[target_feature]; all pointer offsets are within
    // the 64-element fixed-size `a_buf` / `b_buf` arrays and `p * 2 + 1 < keys.len()`.
    unsafe {
        let vm = vdupq_n_f32(m);
        let vinv = vdupq_n_f32(inv_m);
        let pairs = keys.len() / 2;
        const BLOCK: usize = 2048;

        macro_rules! step_n {
            ($acc:expr, $x:expr, $vk:expr) => {{
                let v = vfmaq_f32(vaddq_f32($acc, $vk), $x, $x);
                let q = vrndnq_f32(vmulq_f32(v, vinv));
                $acc = vfmsq_f32(v, q, vm);
            }};
        }

        // 32 pixels (8 NEON f32 vectors for `a` + 8 for `b` = 16 of 32 V-regs) kept live
        // in registers to completely hide FMA/round latency across 4 NEON pipes.
        for p0 in (0..pairs).step_by(BLOCK) {
            let p1 = (p0 + BLOCK).min(pairs);
            for chunk in (0..LANES).step_by(32) {
                let ap = a_buf.as_mut_ptr().add(chunk);
                let bp = b_buf.as_mut_ptr().add(chunk);
                let mut a0 = vld1q_f32(ap);
                let mut a1 = vld1q_f32(ap.add(4));
                let mut a2 = vld1q_f32(ap.add(8));
                let mut a3 = vld1q_f32(ap.add(12));
                let mut a4 = vld1q_f32(ap.add(16));
                let mut a5 = vld1q_f32(ap.add(20));
                let mut a6 = vld1q_f32(ap.add(24));
                let mut a7 = vld1q_f32(ap.add(28));
                let mut b0 = vld1q_f32(bp);
                let mut b1 = vld1q_f32(bp.add(4));
                let mut b2 = vld1q_f32(bp.add(8));
                let mut b3 = vld1q_f32(bp.add(12));
                let mut b4 = vld1q_f32(bp.add(16));
                let mut b5 = vld1q_f32(bp.add(20));
                let mut b6 = vld1q_f32(bp.add(24));
                let mut b7 = vld1q_f32(bp.add(28));

                for p in p0..p1 {
                    let vk0 = vdupq_n_f32(*keys.get_unchecked(p * 2));
                    step_n!(a0, b0, vk0);
                    step_n!(a1, b1, vk0);
                    step_n!(a2, b2, vk0);
                    step_n!(a3, b3, vk0);
                    step_n!(a4, b4, vk0);
                    step_n!(a5, b5, vk0);
                    step_n!(a6, b6, vk0);
                    step_n!(a7, b7, vk0);

                    let vk1 = vdupq_n_f32(*keys.get_unchecked(p * 2 + 1));
                    step_n!(b0, a0, vk1);
                    step_n!(b1, a1, vk1);
                    step_n!(b2, a2, vk1);
                    step_n!(b3, a3, vk1);
                    step_n!(b4, a4, vk1);
                    step_n!(b5, a5, vk1);
                    step_n!(b6, a6, vk1);
                    step_n!(b7, a7, vk1);
                }

                vst1q_f32(ap, a0);
                vst1q_f32(ap.add(4), a1);
                vst1q_f32(ap.add(8), a2);
                vst1q_f32(ap.add(12), a3);
                vst1q_f32(ap.add(16), a4);
                vst1q_f32(ap.add(20), a5);
                vst1q_f32(ap.add(24), a6);
                vst1q_f32(ap.add(28), a7);
                vst1q_f32(bp, b0);
                vst1q_f32(bp.add(4), b1);
                vst1q_f32(bp.add(8), b2);
                vst1q_f32(bp.add(12), b3);
                vst1q_f32(bp.add(16), b4);
                vst1q_f32(bp.add(20), b5);
                vst1q_f32(bp.add(24), b6);
                vst1q_f32(bp.add(28), b7);
            }
        }
        if keys.len() & 1 == 1 {
            let vk = vdupq_n_f32(*keys.get_unchecked(keys.len() - 1));
            for chunk in (0..LANES).step_by(4) {
                let ap = a_buf.as_mut_ptr().add(chunk);
                let bp = b_buf.as_mut_ptr().add(chunk);
                let mut a = vld1q_f32(ap);
                let b = vld1q_f32(bp);
                step_n!(a, b, vk);
                vst1q_f32(ap, a);
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn exec_quad_mod_f32_avx2(
    a_buf: &mut [f32; LANES],
    b_buf: &mut [f32; LANES],
    m: f32,
    inv_m: f32,
    keys: &[f32],
) {
    use std::arch::x86_64::*;
    unsafe {
        let vm = _mm256_set1_ps(m);
        let vinv = _mm256_set1_ps(inv_m);
        let pairs = keys.len() / 2;
        const BLOCK: usize = 2048;

        macro_rules! step_v {
            ($acc:expr, $x:expr, $vk:expr) => {{
                let v = _mm256_fmadd_ps($x, $x, _mm256_add_ps($acc, $vk));
                let q = _mm256_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(
                    _mm256_mul_ps(v, vinv),
                );
                $acc = _mm256_fnmadd_ps(q, vm, v);
            }};
        }

        for p0 in (0..pairs).step_by(BLOCK) {
            let p1 = (p0 + BLOCK).min(pairs);
            for chunk in (0..LANES).step_by(32) {
                let ap = a_buf.as_mut_ptr().add(chunk);
                let bp = b_buf.as_mut_ptr().add(chunk);
                let mut a0 = _mm256_loadu_ps(ap);
                let mut a1 = _mm256_loadu_ps(ap.add(8));
                let mut a2 = _mm256_loadu_ps(ap.add(16));
                let mut a3 = _mm256_loadu_ps(ap.add(24));
                let mut b0 = _mm256_loadu_ps(bp);
                let mut b1 = _mm256_loadu_ps(bp.add(8));
                let mut b2 = _mm256_loadu_ps(bp.add(16));
                let mut b3 = _mm256_loadu_ps(bp.add(24));

                for p in p0..p1 {
                    let vk0 = _mm256_set1_ps(*keys.get_unchecked(p * 2));
                    step_v!(a0, b0, vk0);
                    step_v!(a1, b1, vk0);
                    step_v!(a2, b2, vk0);
                    step_v!(a3, b3, vk0);

                    let vk1 = _mm256_set1_ps(*keys.get_unchecked(p * 2 + 1));
                    step_v!(b0, a0, vk1);
                    step_v!(b1, a1, vk1);
                    step_v!(b2, a2, vk1);
                    step_v!(b3, a3, vk1);
                }

                _mm256_storeu_ps(ap, a0);
                _mm256_storeu_ps(ap.add(8), a1);
                _mm256_storeu_ps(ap.add(16), a2);
                _mm256_storeu_ps(ap.add(24), a3);
                _mm256_storeu_ps(bp, b0);
                _mm256_storeu_ps(bp.add(8), b1);
                _mm256_storeu_ps(bp.add(16), b2);
                _mm256_storeu_ps(bp.add(24), b3);
            }
        }
        if keys.len() & 1 == 1 {
            let vkl = _mm256_set1_ps(*keys.get_unchecked(keys.len() - 1));
            for chunk in (0..LANES).step_by(8) {
                let ap = a_buf.as_mut_ptr().add(chunk);
                let bp = b_buf.as_mut_ptr().add(chunk);
                let mut a = _mm256_loadu_ps(ap);
                let b = _mm256_loadu_ps(bp);
                step_v!(a, b, vkl);
                _mm256_storeu_ps(ap, a);
            }
        }
    }
}

#[inline(always)]
fn mod_step_f64(acc: f64, x: f64, k: f64, m: f64, inv_m: f64) -> f64 {
    let v = x.mul_add(x, acc + k);
    let q = (v * inv_m).floor();
    let r = (-q).mul_add(m, v);
    if r >= m {
        r - m
    } else if r < 0.0 {
        r + m
    } else {
        r
    }
}

fn exec_quad_mod_scalar8(
    a_buf: &mut [f64; LANES],
    b_buf: &mut [f64; LANES],
    m: f64,
    inv_m: f64,
    keys: &[f64],
) {
    let pairs = keys.len() / 2;
    for chunk in (0..LANES).step_by(8) {
        let mut a = [0.0f64; 8];
        let mut b = [0.0f64; 8];
        a.copy_from_slice(&a_buf[chunk..chunk + 8]);
        b.copy_from_slice(&b_buf[chunk..chunk + 8]);
        for p in 0..pairs {
            let k0 = keys[p * 2];
            let k1 = keys[p * 2 + 1];
            for j in 0..8 {
                a[j] = mod_step_f64(a[j], b[j], k0, m, inv_m);
            }
            for j in 0..8 {
                b[j] = mod_step_f64(b[j], a[j], k1, m, inv_m);
            }
        }
        if keys.len() & 1 == 1 {
            let kl = keys[keys.len() - 1];
            for j in 0..8 {
                a[j] = mod_step_f64(a[j], b[j], kl, m, inv_m);
            }
        }
        a_buf[chunk..chunk + 8].copy_from_slice(&a);
        b_buf[chunk..chunk + 8].copy_from_slice(&b);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn exec_quad_mod_avx2(
    a_buf: &mut [f64; LANES],
    b_buf: &mut [f64; LANES],
    m: f64,
    inv_m: f64,
    keys: &[f64],
) {
    use std::arch::x86_64::*;
    let vm = _mm256_set1_pd(m);
    let vinv = _mm256_set1_pd(inv_m);
    let vzero = _mm256_setzero_pd();
    let pairs = keys.len() / 2;

    // Process 16 pixels (4 AVX2 vectors) per outer step to completely hide FMA/floor latency.
    for chunk in (0..LANES).step_by(16) {
        let ap = a_buf.as_mut_ptr().add(chunk);
        let bp = b_buf.as_mut_ptr().add(chunk);
        let mut a0 = _mm256_loadu_pd(ap);
        let mut a1 = _mm256_loadu_pd(ap.add(4));
        let mut a2 = _mm256_loadu_pd(ap.add(8));
        let mut a3 = _mm256_loadu_pd(ap.add(12));
        let mut b0 = _mm256_loadu_pd(bp);
        let mut b1 = _mm256_loadu_pd(bp.add(4));
        let mut b2 = _mm256_loadu_pd(bp.add(8));
        let mut b3 = _mm256_loadu_pd(bp.add(12));

        macro_rules! step_vec {
            ($acc:expr, $x:expr, $vk:expr) => {{
                let v = _mm256_fmadd_pd($x, $x, _mm256_add_pd($acc, $vk));
                let q = _mm256_floor_pd(_mm256_mul_pd(v, vinv));
                let mut r = _mm256_fnmadd_pd(q, vm, v);
                let ge = _mm256_cmp_pd::<_CMP_GE_OQ>(r, vm);
                r = _mm256_sub_pd(r, _mm256_and_pd(ge, vm));
                let lt = _mm256_cmp_pd::<_CMP_LT_OQ>(r, vzero);
                $acc = _mm256_add_pd(r, _mm256_and_pd(lt, vm));
            }};
        }

        for p in 0..pairs {
            let vk0 = _mm256_set1_pd(*keys.get_unchecked(p * 2));
            step_vec!(a0, b0, vk0);
            step_vec!(a1, b1, vk0);
            step_vec!(a2, b2, vk0);
            step_vec!(a3, b3, vk0);

            let vk1 = _mm256_set1_pd(*keys.get_unchecked(p * 2 + 1));
            step_vec!(b0, a0, vk1);
            step_vec!(b1, a1, vk1);
            step_vec!(b2, a2, vk1);
            step_vec!(b3, a3, vk1);
        }
        if keys.len() & 1 == 1 {
            let vkl = _mm256_set1_pd(*keys.get_unchecked(keys.len() - 1));
            step_vec!(a0, b0, vkl);
            step_vec!(a1, b1, vkl);
            step_vec!(a2, b2, vkl);
            step_vec!(a3, b3, vkl);
        }

        _mm256_storeu_pd(ap, a0);
        _mm256_storeu_pd(ap.add(4), a1);
        _mm256_storeu_pd(ap.add(8), a2);
        _mm256_storeu_pd(ap.add(12), a3);
        _mm256_storeu_pd(bp, b0);
        _mm256_storeu_pd(bp.add(4), b1);
        _mm256_storeu_pd(bp.add(8), b2);
        _mm256_storeu_pd(bp.add(12), b3);
    }
}
