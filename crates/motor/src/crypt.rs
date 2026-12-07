//! Gestor de seguridad estándar del PDF: RC4 (40–128 bits), AES-128 y AES-256.
//!
//! Muchísimos PDFs van cifrados sin contraseña de apertura (solo restringen
//! imprimir o copiar): se abren con la contraseña vacía, que es lo que hace
//! cualquier visor.

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use md5::{Digest, Md5};
use sha2::{Sha256, Sha384, Sha512};

use crate::error::{Error, Result};
use crate::object::{Dict, ObjRef, Object};

/// Relleno estándar de contraseñas (Algoritmo 2).
const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    None,
    Rc4,
    Aes128,
    Aes256,
}

#[derive(Debug, Clone)]
pub struct Crypt {
    key: Vec<u8>,
    pub streams: Method,
    pub strings: Method,
    pub encrypt_metadata: bool,
    /// true si se abrió con la contraseña de propietario (todos los permisos).
    pub owner: bool,
    /// Permisos (/P).
    pub permissions: i32,
}

// ----------------------------------------------------------------------
// Primitivas
// ----------------------------------------------------------------------

pub fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, j as usize);
    }
    let (mut i, mut j) = (0u8, 0u8);
    data.iter()
        .map(|&b| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(s[i as usize]);
            s.swap(i as usize, j as usize);
            b ^ s[s[i as usize].wrapping_add(s[j as usize]) as usize]
        })
        .collect()
}

fn md5(parts: &[&[u8]]) -> [u8; 16] {
    let mut h = Md5::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

enum AesKey {
    K128(aes::Aes128),
    K256(aes::Aes256),
}

impl AesKey {
    fn new(key: &[u8]) -> Option<AesKey> {
        match key.len() {
            16 => Some(AesKey::K128(aes::Aes128::new(GenericArray::from_slice(
                key,
            )))),
            32 => Some(AesKey::K256(aes::Aes256::new(GenericArray::from_slice(
                key,
            )))),
            _ => None,
        }
    }
    fn decrypt(&self, b: &mut [u8]) {
        let b = GenericArray::from_mut_slice(b);
        match self {
            AesKey::K128(k) => k.decrypt_block(b),
            AesKey::K256(k) => k.decrypt_block(b),
        }
    }
    fn encrypt(&self, b: &mut [u8]) {
        let b = GenericArray::from_mut_slice(b);
        match self {
            AesKey::K128(k) => k.encrypt_block(b),
            AesKey::K256(k) => k.encrypt_block(b),
        }
    }
}

/// AES-CBC: descifra `data` con el IV dado. No quita relleno.
fn aes_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let Some(k) = AesKey::new(key) else {
        return Vec::new();
    };
    let mut prev = [0u8; 16];
    prev.copy_from_slice(&iv[..16]);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(16) {
        let mut b = [0u8; 16];
        b.copy_from_slice(chunk);
        k.decrypt(&mut b);
        for i in 0..16 {
            b[i] ^= prev[i];
        }
        prev.copy_from_slice(chunk);
        out.extend_from_slice(&b);
    }
    out
}

fn aes_cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let Some(k) = AesKey::new(key) else {
        return Vec::new();
    };
    let mut prev = [0u8; 16];
    prev.copy_from_slice(&iv[..16]);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(16) {
        let mut b = [0u8; 16];
        for i in 0..16 {
            b[i] = chunk[i] ^ prev[i];
        }
        k.encrypt(&mut b);
        prev = b;
        out.extend_from_slice(&b);
    }
    out
}

/// Datos AES de un PDF: 16 bytes de IV + texto cifrado con relleno PKCS#7.
fn aes_pdf_decrypt(key: &[u8], data: &[u8]) -> Vec<u8> {
    if data.len() < 32 {
        return Vec::new();
    }
    let body = &data[16..data.len() - (data.len() - 16) % 16];
    let mut out = aes_cbc_decrypt(key, &data[..16], body);
    // Relleno PKCS#7 (tolerante con rellenos inválidos).
    if let Some(&p) = out.last() {
        let p = p as usize;
        if (1..=16).contains(&p)
            && out.len() >= p
            && out[out.len() - p..].iter().all(|&v| v as usize == p)
        {
            out.truncate(out.len() - p);
        }
    }
    out
}

/// Algoritmo 2.B (R6): hash iterativo con SHA-256/384/512 y AES-128.
fn hash_r6(pw: &[u8], salt: &[u8], udata: &[u8]) -> [u8; 32] {
    let mut k: Vec<u8> = Sha256::new()
        .chain_update(pw)
        .chain_update(salt)
        .chain_update(udata)
        .finalize()
        .to_vec();
    let mut i = 0u32;
    loop {
        let mut k1 = Vec::with_capacity((pw.len() + k.len() + udata.len()) * 64);
        for _ in 0..64 {
            k1.extend_from_slice(pw);
            k1.extend_from_slice(&k);
            k1.extend_from_slice(udata);
        }
        let e = aes_cbc_encrypt(&k[..16], &k[16..32], &k1);
        let m = e[..16].iter().map(|&b| b as u32).sum::<u32>() % 3;
        k = match m {
            0 => Sha256::digest(&e).to_vec(),
            1 => Sha384::digest(&e).to_vec(),
            _ => Sha512::digest(&e).to_vec(),
        };
        i += 1;
        if i >= 64 && (*e.last().unwrap() as u32) <= i - 32 {
            break;
        }
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&k[..32]);
    out
}

fn pad_password(pw: &[u8]) -> [u8; 32] {
    let mut out = PAD;
    let n = pw.len().min(32);
    out[..n].copy_from_slice(&pw[..n]);
    out[n..].copy_from_slice(&PAD[..32 - n]);
    out
}

// ----------------------------------------------------------------------
// Gestor de seguridad
// ----------------------------------------------------------------------

fn bytes(d: &Dict, k: &[u8]) -> Vec<u8> {
    d.get(k)
        .and_then(|o| o.as_string())
        .map(|s| s.to_vec())
        .unwrap_or_default()
}

fn method_of(enc: &Dict, filter_name: Option<&[u8]>, v: i64) -> Method {
    if v < 4 {
        return Method::Rc4;
    }
    let Some(name) = filter_name else {
        return Method::None;
    };
    if name == b"Identity" {
        return Method::None;
    }
    let cfm = enc
        .get(b"CF")
        .and_then(|o| o.as_dict())
        .and_then(|cf| cf.get(name))
        .and_then(|o| o.as_dict())
        .and_then(|d| d.get_name(b"CFM"));
    match cfm {
        Some(b"V2") => Method::Rc4,
        Some(b"AESV2") => Method::Aes128,
        Some(b"AESV3") => Method::Aes256,
        Some(b"None") | None => Method::None,
        Some(_) => Method::None,
    }
}

impl Crypt {
    /// Prepara el descifrado. `enc` es el diccionario /Encrypt (con sus valores
    /// directos), `id0` el primer elemento de /ID del trailer.
    pub fn new(enc: &Dict, id0: &[u8], password: &[u8]) -> Result<Crypt> {
        let filter = enc.get_name(b"Filter").unwrap_or(b"Standard");
        if filter != b"Standard" {
            return Err(Error::Unsupported(format!(
                "cifrado con gestor {}",
                String::from_utf8_lossy(filter)
            )));
        }
        let v = enc.get_int(b"V").unwrap_or(0);
        let r = enc.get_int(b"R").unwrap_or(2);
        let o = bytes(enc, b"O");
        let u = bytes(enc, b"U");
        let p = enc.get_int(b"P").unwrap_or(-1) as i32;
        let encrypt_metadata = enc
            .get(b"EncryptMetadata")
            .and_then(|o| o.as_bool())
            .unwrap_or(true);
        let streams = method_of(enc, enc.get_name(b"StmF"), v);
        let strings = method_of(enc, enc.get_name(b"StrF"), v);

        if r >= 5 {
            // AES-256 (R5 provisional de Adobe y R6 definitivo).
            if o.len() < 48 || u.len() < 48 {
                return Err(Error::invalid("cifrado AES-256 con /O o /U incompletos"));
            }
            let pw = &password[..password.len().min(127)];
            let h = |pw: &[u8], salt: &[u8], ud: &[u8]| -> [u8; 32] {
                if r >= 6 {
                    hash_r6(pw, salt, ud)
                } else {
                    Sha256::new()
                        .chain_update(pw)
                        .chain_update(salt)
                        .chain_update(ud)
                        .finalize()
                        .into()
                }
            };
            let (key, owner) = if h(pw, &o[32..40], &u[..48]) == o[..32] {
                let ik = h(pw, &o[40..48], &u[..48]);
                (aes_cbc_decrypt(&ik, &[0u8; 16], &bytes(enc, b"OE")), true)
            } else if h(pw, &u[32..40], &[]) == u[..32] {
                let ik = h(pw, &u[40..48], &[]);
                (aes_cbc_decrypt(&ik, &[0u8; 16], &bytes(enc, b"UE")), false)
            } else {
                return Err(Error::Password);
            };
            if key.len() != 32 {
                return Err(Error::invalid("clave AES-256 inválida"));
            }
            return Ok(Crypt {
                key,
                streams,
                strings,
                encrypt_metadata,
                owner,
                permissions: p,
            });
        }

        let len = if r == 2 {
            5
        } else {
            (enc.get_int(b"Length").unwrap_or(40) / 8).clamp(5, 16) as usize
        };
        let file_key = |pw: &[u8]| -> Vec<u8> {
            let mut h = Md5::new();
            h.update(pad_password(pw));
            h.update(&o[..o.len().min(32)]);
            h.update(p.to_le_bytes());
            h.update(id0);
            if r >= 4 && !encrypt_metadata {
                h.update([0xFF; 4]);
            }
            let mut d: [u8; 16] = h.finalize().into();
            if r >= 3 {
                for _ in 0..50 {
                    d = md5(&[&d[..len]]);
                }
            }
            d[..len].to_vec()
        };
        let check_user = |key: &[u8]| -> bool {
            if r == 2 {
                rc4(key, &PAD) == u.get(..32).unwrap_or(&[])
            } else {
                let mut x = rc4(key, &md5(&[&PAD, id0]));
                for i in 1..=19u8 {
                    let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
                    x = rc4(&k, &x);
                }
                u.len() >= 16 && x[..16] == u[..16]
            }
        };

        // ¿Es la contraseña de usuario?
        let key = file_key(password);
        if check_user(&key) {
            return Ok(Crypt {
                key,
                streams,
                strings,
                encrypt_metadata,
                owner: false,
                permissions: p,
            });
        }
        // ¿Es la de propietario? Se recupera la de usuario a partir de /O.
        let mut ok = md5(&[&pad_password(password)]);
        if r >= 3 {
            for _ in 0..50 {
                ok = md5(&[&ok]);
            }
        }
        let okey = &ok[..len];
        let user_pw = if r == 2 {
            rc4(okey, &o)
        } else {
            let mut x = o.clone();
            for i in (0..=19u8).rev() {
                let k: Vec<u8> = okey.iter().map(|b| b ^ i).collect();
                x = rc4(&k, &x);
            }
            x
        };
        let key = file_key(&user_pw);
        if check_user(&key) {
            return Ok(Crypt {
                key,
                streams,
                strings,
                encrypt_metadata,
                owner: true,
                permissions: p,
            });
        }
        Err(Error::Password)
    }

    fn object_key(&self, id: ObjRef, method: Method) -> Vec<u8> {
        if method == Method::Aes256 {
            return self.key.clone();
        }
        let n = id.num.to_le_bytes();
        let g = id.generation.to_le_bytes();
        let mut h = Md5::new();
        h.update(&self.key);
        h.update(&n[..3]);
        h.update(g);
        if method == Method::Aes128 {
            h.update(b"sAlT");
        }
        let d: [u8; 16] = h.finalize().into();
        d[..(self.key.len() + 5).min(16)].to_vec()
    }

    fn decrypt(&self, id: ObjRef, method: Method, data: &[u8]) -> Vec<u8> {
        match method {
            Method::None => data.to_vec(),
            Method::Rc4 => rc4(&self.object_key(id, method), data),
            Method::Aes128 | Method::Aes256 => aes_pdf_decrypt(&self.object_key(id, method), data),
        }
    }

    pub fn decrypt_stream(&self, id: ObjRef, data: &[u8]) -> Vec<u8> {
        self.decrypt(id, self.streams, data)
    }

    /// Descifra todas las cadenas de un objeto (recursivo).
    pub fn decrypt_strings(&self, id: ObjRef, o: &mut Object) {
        if self.strings == Method::None {
            return;
        }
        match o {
            Object::String(s) => *s = self.decrypt(id, self.strings, s),
            Object::Array(a) => {
                for x in a {
                    self.decrypt_strings(id, x);
                }
            }
            Object::Dict(d) => self.decrypt_dict(id, d),
            Object::Stream(s) => self.decrypt_dict(id, &mut s.dict),
            _ => {}
        }
    }

    fn decrypt_dict(&self, id: ObjRef, d: &mut Dict) {
        // Las firmas digitales guardan /Contents sin cifrar.
        let is_sig = matches!(d.get_name(b"Type"), Some(b"Sig") | Some(b"DocTimeStamp"));
        for (k, v) in d.iter_mut() {
            if is_sig && k == b"Contents" {
                continue;
            }
            self.decrypt_strings(id, v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc4_vector_conocido() {
        // Vector clásico: clave "Key", texto "Plaintext".
        assert_eq!(
            rc4(b"Key", b"Plaintext"),
            vec![0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]
        );
    }

    #[test]
    fn aes_cbc_ida_y_vuelta() {
        let key = [7u8; 32];
        let iv = [9u8; 16];
        let data: Vec<u8> = (0..64).collect();
        let enc = aes_cbc_encrypt(&key, &iv, &data);
        assert_ne!(enc, data);
        assert_eq!(aes_cbc_decrypt(&key, &iv, &enc), data);
    }
}
