//! Primitivas visuales, iconos vectoriales y utilidades de color para la
//! interfaz de tablet (estilo limpio y redondeado, tipo GoodNotes).

use visor_core::ui::Canvas;

// Paleta profesional «60/30/10»: 60% fondo neutro oscuro (CANVAS/TOP_BAR/TOOLBAR/
// SIDEBAR, todos de la misma familia casi-negra para que no compitan entre sí),
// 30% superficies que flotan encima (CARD/POPOVER/SURFACE_ALT()/bordes, un peldaño
// más claras) y 10% acento (ACCENT, reservado para la acción principal y estados
// activos — el resto de la interfaz es deliberadamente neutra para que resalte).
#[allow(non_snake_case)]
pub fn CANVAS_BG() -> u32 { if is_light_theme() { 0xF4F5F7 } else { 0x121317 } }
#[allow(non_snake_case)]
pub fn TOP_BAR_BG() -> u32 { if is_light_theme() { 0xFFFFFF } else { 0x101114 } }
#[allow(non_snake_case)]
pub fn TOOL_BAR_BG() -> u32 { if is_light_theme() { 0xFFFFFF } else { 0x16181D } }
#[allow(non_snake_case)]
pub fn SIDEBAR_BG() -> u32 { if is_light_theme() { 0xFFFFFF } else { 0x16181D } }
#[allow(non_snake_case)]
pub fn POPOVER_BG() -> u32 { if is_light_theme() { 0xFFFFFF } else { 0x1E2027 } }
#[allow(non_snake_case)]
pub fn CARD_BG() -> u32 { if is_light_theme() { 0xFFFFFF } else { 0x1B1D23 } }
#[allow(non_snake_case)]
pub fn SURFACE_ALT() -> u32 { if is_light_theme() { 0xEDEEF1 } else { 0x262933 } }
#[allow(non_snake_case)]
pub fn BORDER() -> u32 { if is_light_theme() { 0xDDDFE3 } else { 0x2E323C } }
#[allow(non_snake_case)]
pub fn DIVIDER() -> u32 { if is_light_theme() { 0xE7E8EB } else { 0x23252C } }
#[allow(non_snake_case)]
pub fn TEXT_PRIMARY() -> u32 { if is_light_theme() { 0x16181D } else { 0xF5F6F8 } }
#[allow(non_snake_case)]
pub fn TEXT_SECONDARY() -> u32 { if is_light_theme() { 0x5B6472 } else { 0x9BA1AE } }
#[allow(non_snake_case)]
pub fn TEXT_DISABLED() -> u32 { if is_light_theme() { 0xA8ADB6 } else { 0x565B66 } }
pub const ACCENT: u32 = 0x8A05BE;
pub const ACCENT_SOFT: u32 = 0x2E1240;
pub const DANGER: u32 = 0xE5484D;
pub const ORANGE: u32 = 0xF5A524;

static LIGHT_THEME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Activa/desactiva el tema claro (afecta a todos los colores de superficie/texto;
/// los de acento, peligro y aviso se mantienen iguales en ambos temas).
pub fn set_light_theme(on: bool) {
    LIGHT_THEME.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Si el tema claro está activo.
pub fn is_light_theme() -> bool {
    LIGHT_THEME.load(std::sync::atomic::Ordering::Relaxed)
}

/// Mezcla un píxel (x, y) con color `c` (0RGB) y opacidad `alpha` (0..=255).
#[inline(always)]
pub fn blend_px(cv: &mut Canvas, x: i32, y: i32, c: u32, alpha: u8) {
    if alpha == 0 || x < 0 || y < 0 || x as usize >= cv.w || y as usize >= cv.h {
        return;
    }
    let idx = y as usize * cv.w + x as usize;
    if alpha == 255 {
        cv.px[idx] = c;
        return;
    }
    let a = alpha as u32;
    let ia = 255 - a;
    let d = cv.px[idx];
    let r = (((((c >> 16) & 0xFF) * a + ((d >> 16) & 0xFF) * ia) + 128) * 257) >> 16;
    let g = (((((c >> 8) & 0xFF) * a + ((d >> 8) & 0xFF) * ia) + 128) * 257) >> 16;
    let b = ((((c & 0xFF) * a + (d & 0xFF) * ia) + 128) * 257) >> 16;
    cv.px[idx] = (r << 16) | (g << 8) | b;
}

/// Rellena un rectángulo con transparencia `alpha` (0..=255).
pub fn fill_alpha(cv: &mut Canvas, x0: i32, y0: i32, x1: i32, y1: i32, c: u32, alpha: u8) {
    if alpha == 0 {
        return;
    }
    if alpha == 255 {
        cv.fill(x0, y0, x1, y1, c);
        return;
    }
    let x0 = x0.clamp(0, cv.w as i32) as usize;
    let x1 = x1.clamp(0, cv.w as i32) as usize;
    let y0 = y0.clamp(0, cv.h as i32) as usize;
    let y1 = y1.clamp(0, cv.h as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let a = alpha as u32;
    let ia = 255 - a;
    let (cr, cg, cb) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
    for y in y0..y1 {
        let row = &mut cv.px[y * cv.w + x0..y * cv.w + x1];
        for p in row.iter_mut() {
            let d = *p;
            let r = (((cr * a + ((d >> 16) & 0xFF) * ia) + 128) * 257) >> 16;
            let g = (((cg * a + ((d >> 8) & 0xFF) * ia) + 128) * 257) >> 16;
            let b = (((cb * a + (d & 0xFF) * ia) + 128) * 257) >> 16;
            *p = (r << 16) | (g << 8) | b;
        }
    }
}

/// Rectángulo con esquinas redondeadas y antialiasing analítico (sin rasterizador).
pub fn fill_rrect(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32, alpha: u8) {
    if w <= 0.0 || h <= 0.0 || alpha == 0 {
        return;
    }
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    if r <= 0.5 {
        fill_alpha(
            cv,
            x.round() as i32,
            y.round() as i32,
            (x + w).round() as i32,
            (y + h).round() as i32,
            c,
            alpha,
        );
        return;
    }
    let x0 = (x.floor() as i32).max(0);
    let y0 = (y.floor() as i32).max(0);
    let x1 = ((x + w).ceil() as i32).min(cv.w as i32);
    let y1 = ((y + h).ceil() as i32).min(cv.h as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let cx0 = x + r;
    let cy0 = y + r;
    let cx1 = x + w - r;
    let cy1 = y + h - r;

    // Franja central completamente interior (relleno rápido por fila).
    let mid_y0 = (cy0.ceil() as i32).clamp(y0, y1);
    let mid_y1 = (cy1.floor() as i32).clamp(y0, y1);
    let in_x0 = (x.ceil() as i32).clamp(x0, x1);
    let in_x1 = ((x + w).floor() as i32).clamp(x0, x1);
    if mid_y0 < mid_y1 && in_x0 < in_x1 {
        fill_alpha(cv, in_x0, mid_y0, in_x1, mid_y1, c, alpha);
    }

    let a_scale = alpha as f32;
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let in_mid_y = py >= mid_y0 && py < mid_y1;
        let dy = if fy < cy0 {
            cy0 - fy
        } else if fy > cy1 {
            fy - cy1
        } else {
            0.0
        };
        for px in x0..x1 {
            if in_mid_y && px >= in_x0 && px < in_x1 {
                continue;
            }
            let fx = px as f32 + 0.5;
            let dx = if fx < cx0 {
                cx0 - fx
            } else if fx > cx1 {
                fx - cx1
            } else {
                0.0
            };
            let dist = if dx > 0.0 && dy > 0.0 {
                (dx * dx + dy * dy).sqrt() - r
            } else {
                // Distancia al borde recto más cercano.
                let ex = (x - fx).max(fx - (x + w));
                let ey = (y - fy).max(fy - (y + h));
                ex.max(ey)
            };
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(cv, px, py, c, (cov * a_scale + 0.5) as u8);
            }
        }
    }
}

/// Borde redondeado con antialiasing.
#[allow(clippy::too_many_arguments)]
pub fn stroke_rrect(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, r: f32, thickness: f32, c: u32, alpha: u8) {
    if w <= 0.0 || h <= 0.0 || thickness <= 0.0 || alpha == 0 {
        return;
    }
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let half = thickness * 0.5;
    let x0 = ((x - half - 1.0).floor() as i32).max(0);
    let y0 = ((y - half - 1.0).floor() as i32).max(0);
    let x1 = ((x + w + half + 1.0).ceil() as i32).min(cv.w as i32);
    let y1 = ((y + h + half + 1.0).ceil() as i32).min(cv.h as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let bx = (w * 0.5 - r).max(0.0);
    let by = (h * 0.5 - r).max(0.0);
    let a_scale = alpha as f32;
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let qy = (fy - cy).abs() - by;
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let qx = (fx - cx).abs() - bx;
            let sd = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r;
            let cov = (half + 0.5 - sd.abs()).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(cv, px, py, c, (cov * a_scale + 0.5) as u8);
            }
        }
    }
}

/// Círculo relleno con antialiasing analítico.
pub fn fill_circle(cv: &mut Canvas, cx: f32, cy: f32, r: f32, c: u32, alpha: u8) {
    if r <= 0.0 || alpha == 0 {
        return;
    }
    let x0 = ((cx - r - 1.0).floor() as i32).max(0);
    let y0 = ((cy - r - 1.0).floor() as i32).max(0);
    let x1 = ((cx + r + 1.0).ceil() as i32).min(cv.w as i32);
    let y1 = ((cy + r + 1.0).ceil() as i32).min(cv.h as i32);
    let a_scale = alpha as f32;
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - cy;
        let dy2 = dy * dy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - cx;
            let d = (dx * dx + dy2).sqrt();
            let cov = (r + 0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(cv, px, py, c, (cov * a_scale + 0.5) as u8);
            }
        }
    }
}

/// Anillo circular con antialiasing.
pub fn stroke_circle(cv: &mut Canvas, cx: f32, cy: f32, r: f32, thickness: f32, c: u32, alpha: u8) {
    if r <= 0.0 || thickness <= 0.0 || alpha == 0 {
        return;
    }
    let half = thickness * 0.5;
    let outer = r + half + 1.0;
    let x0 = ((cx - outer).floor() as i32).max(0);
    let y0 = ((cy - outer).floor() as i32).max(0);
    let x1 = ((cx + outer).ceil() as i32).min(cv.w as i32);
    let y1 = ((cy + outer).ceil() as i32).min(cv.h as i32);
    let a_scale = alpha as f32;
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - cy;
        let dy2 = dy * dy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - cx;
            let d = (dx * dx + dy2).sqrt();
            let cov = (half + 0.5 - (d - r).abs()).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(cv, px, py, c, (cov * a_scale + 0.5) as u8);
            }
        }
    }
}

/// Segmento con extremos redondeados y antialiasing (para iconos vectoriales).
#[allow(clippy::too_many_arguments)]
pub fn draw_line(cv: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, c: u32, alpha: u8) {
    let half = thickness * 0.5;
    let pad = half + 1.5;
    let bx0 = ((x0.min(x1) - pad).floor() as i32).max(0);
    let by0 = ((y0.min(y1) - pad).floor() as i32).max(0);
    let bx1 = ((x0.max(x1) + pad).ceil() as i32).min(cv.w as i32);
    let by1 = ((y0.max(y1) + pad).ceil() as i32).min(cv.h as i32);
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = dx * dx + dy * dy;
    let a_scale = alpha as f32;
    for py in by0..by1 {
        let fy = py as f32 + 0.5;
        for px in bx0..bx1 {
            let fx = px as f32 + 0.5;
            let t = if len2 > 1e-6 {
                (((fx - x0) * dx + (fy - y0) * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let dist = (fx - (x0 + t * dx)).hypot(fy - (y0 + t * dy));
            let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(cv, px, py, c, (cov * a_scale + 0.5) as u8);
            }
        }
    }
}

// ----------------------------------------------------------------------
// Iconos vectoriales limpios (centrados en cx, cy con escala s)
// ----------------------------------------------------------------------

/// Flecha atrás `‹`.
pub fn icon_back(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (2.1 * s).max(1.5);
    draw_line(cv, cx + 3.0 * s, cy - 6.5 * s, cx - 3.5 * s, cy, t, c, 255);
    draw_line(cv, cx - 3.5 * s, cy, cx + 3.0 * s, cy + 6.5 * s, t, c, 255);
}

/// Flecha adelante `›`.
pub fn icon_next(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (2.0 * s).max(1.5);
    draw_line(cv, cx - 3.0 * s, cy - 5.5 * s, cx + 3.0 * s, cy, t, c, 255);
    draw_line(cv, cx + 3.0 * s, cy, cx - 3.0 * s, cy + 5.5 * s, t, c, 255);
}

/// Icono de barra lateral / miniaturas de páginas.
pub fn icon_sidebar(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let w = 18.0 * s;
    let h = 14.0 * s;
    let x = cx - w * 0.5;
    let y = cy - h * 0.5;
    let t = (1.6 * s).max(1.2);
    stroke_rrect(cv, x, y, w, h, 3.0 * s, t, c, 255);
    let sx = x + 6.0 * s;
    draw_line(cv, sx, y + 1.0 * s, sx, y + h - 1.0 * s, t, c, 255);
    // Pequeñas líneas simulando miniaturas en la barra izquierda.
    draw_line(cv, x + 2.4 * s, y + 4.0 * s, sx - 2.0 * s, y + 4.0 * s, (1.4 * s).max(1.0), c, 210);
    draw_line(cv, x + 2.4 * s, y + 7.2 * s, sx - 2.0 * s, y + 7.2 * s, (1.4 * s).max(1.0), c, 210);
    draw_line(cv, x + 2.4 * s, y + 10.4 * s, sx - 2.0 * s, y + 10.4 * s, (1.4 * s).max(1.0), c, 210);
}

/// Icono de menú hamburguesa (tres líneas horizontales).
pub fn icon_menu(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let w = 17.0 * s;
    let t = (2.0 * s).max(1.4);
    draw_line(cv, cx - w * 0.5, cy - 5.2 * s, cx + w * 0.5, cy - 5.2 * s, t, c, 255);
    draw_line(cv, cx - w * 0.5, cy, cx + w * 0.5, cy, t, c, 255);
    draw_line(cv, cx - w * 0.5, cy + 5.2 * s, cx + w * 0.5, cy + 5.2 * s, t, c, 255);
}

/// Icono de bolígrafo diagonal limpio.
pub fn icon_pen(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32, tip: u32) {
    // Cuerpo inclinado.
    draw_line(cv, cx - 4.5 * s, cy + 4.5 * s, cx + 5.5 * s, cy - 5.5 * s, 4.4 * s, c, 255);
    // Punta fina con el color activo del bolígrafo.
    draw_line(cv, cx - 7.8 * s, cy + 7.8 * s, cx - 4.0 * s, cy + 4.0 * s, 2.2 * s, tip, 255);
    fill_circle(cv, cx - 7.8 * s, cy + 7.8 * s, 1.3 * s, tip, 255);
    // Detalle superior.
    draw_line(cv, cx + 2.5 * s, cy - 5.0 * s, cx + 5.0 * s, cy - 2.5 * s, 1.4 * s, TOOL_BAR_BG(), 220);
}

/// Icono de subrayador biselado con punta de color.
pub fn icon_highlighter(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32, tip: u32) {
    // Trazo luminoso debajo.
    draw_line(cv, cx - 7.5 * s, cy + 8.0 * s, cx + 5.5 * s, cy + 8.0 * s, 3.0 * s, tip, 200);
    // Cuerpo ancho del marcador.
    draw_line(cv, cx - 3.5 * s, cy + 2.5 * s, cx + 4.8 * s, cy - 5.8 * s, 6.2 * s, c, 255);
    // Punta biselada del color del subrayador.
    draw_line(cv, cx - 6.8 * s, cy + 5.8 * s, cx - 3.2 * s, cy + 2.2 * s, 4.4 * s, tip, 255);
}

/// Icono de cuadro de texto (`T` limpia con barra inferior del color activo).
pub fn icon_text(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32, accent: u32) {
    let t = (2.0 * s).max(1.4);
    // Travesaño superior de la T.
    draw_line(cv, cx - 5.5 * s, cy - 6.2 * s, cx + 5.5 * s, cy - 6.2 * s, t, c, 255);
    // Fuste vertical de la T.
    draw_line(cv, cx, cy - 6.0 * s, cx, cy + 4.8 * s, t, c, 255);
    // Pequeños remates en la base.
    draw_line(cv, cx - 2.6 * s, cy + 4.8 * s, cx + 2.6 * s, cy + 4.8 * s, (1.5 * s).max(1.1), c, 230);
    // Barra de color activo debajo.
    draw_line(cv, cx - 6.0 * s, cy + 8.0 * s, cx + 6.0 * s, cy + 8.0 * s, (2.4 * s).max(1.8), accent, 255);
}

/// Icono de lazo de selección (bucle discontinuo + nudo/cuerda).
pub fn icon_lasso(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.65 * s).max(1.2);
    let rx = 7.4 * s;
    let ry = 5.4 * s;
    let oy = cy - 1.6 * s;
    // 7 pequeños arcos discontinuos formando el lazo ovalado.
    let segs = 7usize;
    for i in 0..segs {
        let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU + 0.15;
        let a1 = a0 + (std::f32::consts::TAU / segs as f32) * 0.58;
        let p0 = (cx + rx * a0.cos(), oy + ry * a0.sin());
        let pm = (cx + rx * ((a0 + a1) * 0.5).cos(), oy + ry * ((a0 + a1) * 0.5).sin());
        let p1 = (cx + rx * a1.cos(), oy + ry * a1.sin());
        draw_line(cv, p0.0, p0.1, pm.0, pm.1, t, c, 255);
        draw_line(cv, pm.0, pm.1, p1.0, p1.1, t, c, 255);
    }
    // Nudo y rabito inferior del lazo.
    fill_circle(cv, cx + 1.8 * s, oy + ry, 1.9 * s, ACCENT, 255);
    draw_line(cv, cx + 1.8 * s, oy + ry + 1.0 * s, cx + 0.4 * s, cy + 7.4 * s, t, c, 255);
    draw_line(cv, cx + 0.4 * s, cy + 7.4 * s, cx + 4.4 * s, cy + 8.4 * s, t, c, 255);
}

/// Dibuja una polilínea discontinua limpia (para el bucle del lazo en vivo).
pub fn draw_dashed_polyline(cv: &mut Canvas, pts: &[(f32, f32)], width: f32, dash: f32, gap: f32, c: u32, alpha: u8) {
    if pts.len() < 2 {
        return;
    }
    let period = (dash + gap).max(1.0);
    let mut dist = 0.0f32;
    for w in pts.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        let seg = (x1 - x0).hypot(y1 - y0);
        if seg < 0.01 {
            continue;
        }
        let mut t = 0.0f32;
        while t < seg {
            let phase = (dist + t) % period;
            if phase < dash {
                let step = (dash - phase).min(seg - t);
                let u0 = t / seg;
                let u1 = (t + step) / seg;
                draw_line(
                    cv,
                    x0 + (x1 - x0) * u0,
                    y0 + (y1 - y0) * u0,
                    x0 + (x1 - x0) * u1,
                    y0 + (y1 - y0) * u1,
                    width,
                    c,
                    alpha,
                );
                t += step;
            } else {
                t += (period - phase).min(seg - t);
            }
        }
        dist += seg;
    }
}

/// Dibuja un rectángulo discontinuo (para la caja de selección del lazo).
pub fn draw_dashed_rect(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, width: f32, dash: f32, gap: f32, c: u32, alpha: u8) {
    let pts = [(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)];
    draw_dashed_polyline(cv, &pts, width, dash, gap, c, alpha);
}

/// Icono de borrador inclinado.
pub fn icon_eraser(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    // Línea de borrado.
    draw_line(cv, cx - 6.5 * s, cy + 7.5 * s, cx + 7.0 * s, cy + 7.5 * s, (1.6 * s).max(1.2), TEXT_SECONDARY(), 200);
    // Mitad trasera.
    draw_line(cv, cx + 0.5 * s, cy - 0.5 * s, cx + 4.8 * s, cy - 4.8 * s, 7.6 * s, c, 255);
    // Punta rosada/clara de goma.
    draw_line(cv, cx - 4.2 * s, cy + 4.2 * s, cx - 0.5 * s, cy + 0.5 * s, 7.2 * s, 0xF4A5B5, 255);
}

/// Icono de deshacer (flecha curva hacia la izquierda).
pub fn icon_undo(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.8 * s).max(1.3);
    // Arco parcial hacia la izquierda.
    draw_line(cv, cx - 5.5 * s, cy - 1.5 * s, cx + 2.5 * s, cy - 1.5 * s, t, c, 255);
    draw_line(cv, cx + 2.5 * s, cy - 1.5 * s, cx + 5.8 * s, cy + 1.5 * s, t, c, 255);
    draw_line(cv, cx + 5.8 * s, cy + 1.5 * s, cx + 2.5 * s, cy + 5.2 * s, t, c, 255);
    draw_line(cv, cx + 2.5 * s, cy + 5.2 * s, cx - 1.5 * s, cy + 5.2 * s, t, c, 255);
    // Punta de flecha.
    draw_line(cv, cx - 6.0 * s, cy - 1.5 * s, cx - 2.0 * s, cy - 5.5 * s, t, c, 255);
    draw_line(cv, cx - 6.0 * s, cy - 1.5 * s, cx - 2.0 * s, cy + 2.5 * s, t, c, 255);
}

/// Icono de rehacer (flecha curva hacia la derecha, espejo de deshacer).
pub fn icon_redo(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.8 * s).max(1.3);
    draw_line(cv, cx + 5.5 * s, cy - 1.5 * s, cx - 2.5 * s, cy - 1.5 * s, t, c, 255);
    draw_line(cv, cx - 2.5 * s, cy - 1.5 * s, cx - 5.8 * s, cy + 1.5 * s, t, c, 255);
    draw_line(cv, cx - 5.8 * s, cy + 1.5 * s, cx - 2.5 * s, cy + 5.2 * s, t, c, 255);
    draw_line(cv, cx - 2.5 * s, cy + 5.2 * s, cx + 1.5 * s, cy + 5.2 * s, t, c, 255);
    draw_line(cv, cx + 6.0 * s, cy - 1.5 * s, cx + 2.0 * s, cy - 5.5 * s, t, c, 255);
    draw_line(cv, cx + 6.0 * s, cy - 1.5 * s, cx + 2.0 * s, cy + 2.5 * s, t, c, 255);
}

/// Icono de compartir / exportar PDF (bandeja abierta con flecha hacia arriba).
pub fn icon_share(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.7 * s).max(1.25);
    // Bandeja inferior abierta por arriba.
    draw_line(cv, cx - 6.2 * s, cy + 0.5 * s, cx - 6.2 * s, cy + 6.8 * s, t, c, 255);
    draw_line(cv, cx - 6.2 * s, cy + 6.8 * s, cx + 6.2 * s, cy + 6.8 * s, t, c, 255);
    draw_line(cv, cx + 6.2 * s, cy + 6.8 * s, cx + 6.2 * s, cy + 0.5 * s, t, c, 255);
    // Flecha vertical hacia arriba.
    draw_line(cv, cx, cy + 2.8 * s, cx, cy - 7.0 * s, t, c, 255);
    draw_line(cv, cx, cy - 7.2 * s, cx - 3.6 * s, cy - 3.6 * s, t, c, 255);
    draw_line(cv, cx, cy - 7.2 * s, cx + 3.6 * s, cy - 3.6 * s, t, c, 255);
}

/// Icono de ajustar a página entera.
pub fn icon_fit_page(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.6 * s).max(1.2);
    stroke_rrect(cv, cx - 6.5 * s, cy - 8.0 * s, 13.0 * s, 16.0 * s, 2.0 * s, t, c, 255);
    draw_line(cv, cx, cy - 4.0 * s, cx, cy + 4.0 * s, (1.4 * s).max(1.0), c, 220);
    draw_line(cv, cx - 2.5 * s, cy - 2.0 * s, cx, cy - 4.2 * s, (1.4 * s).max(1.0), c, 220);
    draw_line(cv, cx + 2.5 * s, cy - 2.0 * s, cx, cy - 4.2 * s, (1.4 * s).max(1.0), c, 220);
    draw_line(cv, cx - 2.5 * s, cy + 2.0 * s, cx, cy + 4.2 * s, (1.4 * s).max(1.0), c, 220);
    draw_line(cv, cx + 2.5 * s, cy + 2.0 * s, cx, cy + 4.2 * s, (1.4 * s).max(1.0), c, 220);
}

/// Filled rectangle cover icon showing the active fill color inside a crisp frame.
pub fn icon_cover(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32, fill_col: u32) {
    let w = 14.0 * s;
    let h = 11.0 * s;
    let x0 = cx - w * 0.5;
    let y0 = cy - h * 0.5;
    fill_rrect(cv, x0, y0, w, h, 2.2 * s, fill_col, 240);
    stroke_rrect(cv, x0, y0, w, h, 2.2 * s, (1.6 * s).max(1.2), c, 255);
}

/// Icono de la herramienta de formas vacías: cambia según `kind` (Rect,
/// Ellipse, Line, Arrow) para que el usuario vea qué va a dibujar antes de
/// arrastrar; tocar de nuevo el botón ya activo cicla entre las cuatro.
pub fn icon_shape(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32, kind: visor_core::motor::annot::Shape) {
    use visor_core::motor::annot::Shape;
    let t = (1.7 * s).max(1.2);
    match kind {
        Shape::Rect => {
            stroke_rrect(cv, cx - 7.0 * s, cy - 5.5 * s, 14.0 * s, 11.0 * s, 1.6 * s, t, c, 255);
        }
        Shape::Ellipse => {
            let segs = 28usize;
            let (rx, ry) = (7.0 * s, 5.5 * s);
            for i in 0..segs {
                let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU;
                let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::TAU;
                draw_line(cv, cx + rx * a0.cos(), cy + ry * a0.sin(), cx + rx * a1.cos(), cy + ry * a1.sin(), t, c, 255);
            }
        }
        Shape::Line => {
            draw_line(cv, cx - 7.2 * s, cy + 5.2 * s, cx + 7.2 * s, cy - 5.2 * s, t, c, 255);
        }
        Shape::Arrow => {
            draw_line(cv, cx - 7.2 * s, cy + 5.2 * s, cx + 6.4 * s, cy - 5.0 * s, t, c, 255);
            draw_line(cv, cx + 6.4 * s, cy - 5.0 * s, cx + 1.6 * s, cy - 5.4 * s, t, c, 255);
            draw_line(cv, cx + 6.4 * s, cy - 5.0 * s, cx + 4.4 * s, cy - 0.6 * s, t, c, 255);
        }
    }
}

/// Horizontal page swipe mode icon (page outline with left-right swipe arrows).
pub fn icon_swipe_horiz(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.6 * s).max(1.2);
    stroke_rrect(cv, cx - 7.5 * s, cy - 6.5 * s, 15.0 * s, 13.0 * s, 2.2 * s, t, c, 230);
    draw_line(cv, cx - 4.2 * s, cy, cx + 4.2 * s, cy, (1.5 * s).max(1.0), c, 255);
    draw_line(cv, cx - 2.0 * s, cy - 2.4 * s, cx - 4.4 * s, cy, (1.5 * s).max(1.0), c, 255);
    draw_line(cv, cx - 2.0 * s, cy + 2.4 * s, cx - 4.4 * s, cy, (1.5 * s).max(1.0), c, 255);
    draw_line(cv, cx + 2.0 * s, cy - 2.4 * s, cx + 4.4 * s, cy, (1.5 * s).max(1.0), c, 255);
    draw_line(cv, cx + 2.0 * s, cy + 2.4 * s, cx + 4.4 * s, cy, (1.5 * s).max(1.0), c, 255);
}

/// Icono de carpeta redondeada (para tarjetas de carpeta y selector de destino).
pub fn icon_folder(cv: &mut Canvas, cx: f32, cy: f32, s: f32, col: u32) {
    let w = 22.0 * s;
    let h = 16.0 * s;
    let x0 = cx - w * 0.5;
    let y0 = cy - h * 0.5;
    // Pestaña superior izquierda.
    fill_rrect(cv, x0, y0 - 2.0 * s, w * 0.44, 6.0 * s, 2.2 * s, col, 230);
    // Cuerpo de la carpeta.
    fill_rrect(cv, x0, y0 + 1.5 * s, w, h - 1.5 * s, 3.2 * s, col, 255);
    // Línea sutil superior para dar volumen limpio.
    fill_rrect(cv, x0 + 2.0 * s, y0 + 4.2 * s, w - 4.0 * s, (1.4 * s).max(1.0), 0.7 * s, 0xFFFFFF, 60);
}

/// Icono de añadir página (hoja con un signo «+» centrado).
pub fn icon_add_page(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.6 * s).max(1.2);
    let (w, h) = (13.5 * s, 16.5 * s);
    stroke_rrect(cv, cx - w * 0.5, cy - h * 0.5, w, h, 2.5 * s, t, c, 255);
    let arm = 3.4 * s;
    draw_line(cv, cx - arm, cy, cx + arm, cy, t, c, 255);
    draw_line(cv, cx, cy - arm, cx, cy + arm, t, c, 255);
}

/// Icono de duplicar página (dos hojas superpuestas).
pub fn icon_duplicate_page(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.5 * s).max(1.2);
    let (w, h) = (11.0 * s, 13.5 * s);
    // Hoja trasera (esquina superior izquierda).
    let bx = cx - w * 0.5 - 2.0 * s;
    let by = cy - h * 0.5 - 2.0 * s;
    stroke_rrect(cv, bx, by, w, h, 2.2 * s, t, c, 175);
    // Hoja delantera (esquina inferior derecha).
    let fx = cx - w * 0.5 + 2.0 * s;
    let fy = cy - h * 0.5 + 2.0 * s;
    fill_rrect(cv, fx, fy, w, h, 2.2 * s, POPOVER_BG(), 240);
    stroke_rrect(cv, fx, fy, w, h, 2.2 * s, t, c, 255);
}

/// Icono de flecha hacia arriba (subir página en el orden).
pub fn icon_arrow_up(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.7 * s).max(1.2);
    draw_line(cv, cx, cy + 5.2 * s, cx, cy - 5.2 * s, t, c, 255);
    draw_line(cv, cx, cy - 5.4 * s, cx - 4.0 * s, cy - 1.2 * s, t, c, 255);
    draw_line(cv, cx, cy - 5.4 * s, cx + 4.0 * s, cy - 1.2 * s, t, c, 255);
}

/// Icono de flecha hacia abajo (bajar página en el orden).
pub fn icon_arrow_down(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.7 * s).max(1.2);
    draw_line(cv, cx, cy - 5.2 * s, cx, cy + 5.2 * s, t, c, 255);
    draw_line(cv, cx, cy + 5.4 * s, cx - 4.0 * s, cy + 1.2 * s, t, c, 255);
    draw_line(cv, cx, cy + 5.4 * s, cx + 4.0 * s, cy + 1.2 * s, t, c, 255);
}

/// Icono de girar 90° en sentido horario.
pub fn icon_rotate_cw(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.7 * s).max(1.2);
    let r = 5.4 * s;
    // Arco circular de ~270° (de 135° a -45° en pantalla: abajo-izq -> arriba -> derecha).
    let steps = 12;
    let a0 = 2.45f32;
    let a1 = 7.10f32;
    let mut prev = (cx + r * a0.cos(), cy + r * a0.sin());
    for k in 1..=steps {
        let a = a0 + (a1 - a0) * (k as f32 / steps as f32);
        let cur = (cx + r * a.cos(), cy + r * a.sin());
        draw_line(cv, prev.0, prev.1, cur.0, cur.1, t, c, 255);
        prev = cur;
    }
    // Punta de flecha al final del arco (arriba-derecha).
    draw_line(cv, prev.0, prev.1, prev.0 - 3.8 * s, prev.1 - 0.6 * s, t, c, 255);
    draw_line(cv, prev.0, prev.1, prev.0 - 0.4 * s, prev.1 - 4.0 * s, t, c, 255);
}

/// Icono de papelera (borrar página).
pub fn icon_trash(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.55 * s).max(1.15);
    // Tapa superior + asa.
    draw_line(cv, cx - 6.0 * s, cy - 4.2 * s, cx + 6.0 * s, cy - 4.2 * s, t, c, 255);
    draw_line(cv, cx - 2.3 * s, cy - 4.2 * s, cx - 2.3 * s, cy - 6.4 * s, t, c, 255);
    draw_line(cv, cx - 2.3 * s, cy - 6.4 * s, cx + 2.3 * s, cy - 6.4 * s, t, c, 255);
    draw_line(cv, cx + 2.3 * s, cy - 6.4 * s, cx + 2.3 * s, cy - 4.2 * s, t, c, 255);
    // Cuerpo de la papelera.
    draw_line(cv, cx - 4.6 * s, cy - 3.6 * s, cx - 3.9 * s, cy + 6.4 * s, t, c, 255);
    draw_line(cv, cx - 3.9 * s, cy + 6.4 * s, cx + 3.9 * s, cy + 6.4 * s, t, c, 255);
    draw_line(cv, cx + 3.9 * s, cy + 6.4 * s, cx + 4.6 * s, cy - 3.6 * s, t, c, 255);
    // Barras interiores.
    draw_line(cv, cx - 1.5 * s, cy - 1.2 * s, cx - 1.3 * s, cy + 4.0 * s, (1.25 * s).max(1.0), c, 220);
    draw_line(cv, cx + 1.5 * s, cy - 1.2 * s, cx + 1.3 * s, cy + 4.0 * s, (1.25 * s).max(1.0), c, 220);
}

/// Icono de lupa (buscar texto en el PDF).
pub fn icon_search(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.75 * s).max(1.25);
    let lx = cx - 1.6 * s;
    let ly = cy - 1.6 * s;
    let r = 5.2 * s;
    stroke_circle(cv, lx, ly, r, t, c, 255);
    draw_line(cv, lx + 3.7 * s, ly + 3.7 * s, cx + 6.8 * s, cy + 6.8 * s, t * 1.15, c, 255);
}

/// Icono de ajustar al ancho.
pub fn icon_fit_width(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.6 * s).max(1.2);
    stroke_rrect(cv, cx - 8.0 * s, cy - 6.5 * s, 16.0 * s, 13.0 * s, 2.0 * s, t, c, 255);
    draw_line(cv, cx - 4.2 * s, cy, cx + 4.2 * s, cy, (1.4 * s).max(1.0), c, 220);
    draw_line(cv, cx - 2.0 * s, cy - 2.5 * s, cx - 4.4 * s, cy, (1.4 * s).max(1.0), c, 220);
    draw_line(cv, cx - 2.0 * s, cy + 2.5 * s, cx - 4.4 * s, cy, (1.4 * s).max(1.0), c, 220);
    draw_line(cv, cx + 2.0 * s, cy - 2.5 * s, cx + 4.4 * s, cy, (1.4 * s).max(1.0), c, 220);
    draw_line(cv, cx + 2.0 * s, cy + 2.5 * s, cx + 4.4 * s, cy, (1.4 * s).max(1.0), c, 220);
}

/// Icono de rueda cromática para elegir color HEX personalizado.
pub fn icon_color_wheel(cv: &mut Canvas, cx: f32, cy: f32, r: f32) {
    let outer = r + 1.0;
    let inner = (r * 0.42).max(1.5);
    let x0 = ((cx - outer).floor() as i32).max(0);
    let y0 = ((cy - outer).floor() as i32).max(0);
    let x1 = ((cx + outer).ceil() as i32).min(cv.w as i32);
    let y1 = ((cy + outer).ceil() as i32).min(cv.h as i32);
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - cy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - cx;
            let d = dx.hypot(dy);
            let cov_out = (r + 0.5 - d).clamp(0.0, 1.0);
            let cov_in = (d - inner + 0.5).clamp(0.0, 1.0);
            let cov = cov_out.min(cov_in);
            if cov > 0.0 {
                let mut deg = dy.atan2(dx).to_degrees();
                if deg < 0.0 {
                    deg += 360.0;
                }
                let col = hsv_to_u32(deg, 0.92, 0.98);
                blend_px(cv, px, py, col, (cov * 255.0 + 0.5) as u8);
            }
        }
    }
}

/// Icono `×` para cerrar paneles.
pub fn icon_close(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.8 * s).max(1.3);
    let d = 5.0 * s;
    draw_line(cv, cx - d, cy - d, cx + d, cy + d, t, c, 255);
    draw_line(cv, cx + d, cy - d, cx - d, cy + d, t, c, 255);
}

/// Icono de carimbo/sello: óvalo con una línea de texto dentro.
pub fn icon_stamp(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.5 * s).max(1.1);
    stroke_rrect(cv, cx - 9.0 * s, cy - 7.0 * s, 18.0 * s, 14.0 * s, 6.0 * s, t, c, 255);
    draw_line(cv, cx - 5.0 * s, cy, cx + 5.0 * s, cy, t, c, 255);
    draw_line(cv, cx - 9.0 * s, cy + 9.0 * s, cx + 9.0 * s, cy + 9.0 * s, t, c, 255);
}

/// Icono de marcador de página (bandera/etiqueta); `filled` si la página
/// actual ya tiene marcador manual.
pub fn icon_bookmark(cv: &mut Canvas, cx: f32, cy: f32, s: f32, filled: bool, c: u32) {
    let w = 7.0 * s;
    let top = cy - 9.0 * s;
    let bot = cy + 9.0 * s;
    let pts = [(cx - w, top), (cx + w, top), (cx + w, bot), (cx, bot - 5.0 * s), (cx - w, bot)];
    if filled {
        for i in 1..pts.len() - 1 {
            fill_triangle(cv, pts[0].0, pts[0].1, pts[i].0, pts[i].1, pts[i + 1].0, pts[i + 1].1, c, 255);
        }
    }
    let t = (1.6 * s).max(1.2);
    for i in 0..pts.len() {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[(i + 1) % pts.len()];
        draw_line(cv, x0, y0, x1, y1, t, c, 255);
    }
}

/// Icono de firma: garabato en zigzag con una raya debajo.
pub fn icon_signature(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.6 * s).max(1.2);
    let w = 9.0 * s;
    let pts = [
        (cx - w, cy + 2.0 * s),
        (cx - w * 0.5, cy - 4.0 * s),
        (cx - w * 0.1, cy + 3.0 * s),
        (cx + w * 0.4, cy - 5.0 * s),
        (cx + w * 0.75, cy),
        (cx + w, cy - 2.0 * s),
    ];
    for pair in pts.windows(2) {
        draw_line(cv, pair[0].0, pair[0].1, pair[1].0, pair[1].1, t, c, 255);
    }
    draw_line(cv, cx - w, cy + 7.0 * s, cx + w, cy + 7.0 * s, t, c, 255);
}

/// Icono `+` (botón flotante de añadir).
pub fn icon_plus(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (2.2 * s).max(1.6);
    let d = 7.0 * s;
    draw_line(cv, cx - d, cy, cx + d, cy, t, c, 255);
    draw_line(cv, cx, cy - d, cx, cy + d, t, c, 255);
}

/// Icono de estrella (favorito). Contorno de 5 puntas; si `filled` también
/// rellena el interior con triángulos desde el centro (aproximación simple,
/// suficiente para un icono pequeño).
pub fn icon_star(cv: &mut Canvas, cx: f32, cy: f32, s: f32, filled: bool, c: u32) {
    let r_out = 9.0 * s;
    let r_in = 3.6 * s;
    let mut pts = [(0.0f32, 0.0f32); 10];
    for (i, p) in pts.iter_mut().enumerate() {
        let r = if i % 2 == 0 { r_out } else { r_in };
        let ang = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
        *p = (cx + r * ang.cos(), cy + r * ang.sin());
    }
    if filled {
        // Relleno simple: triángulos desde el centro hacia cada arista.
        for i in 0..10 {
            let (x0, y0) = pts[i];
            let (x1, y1) = pts[(i + 1) % 10];
            fill_triangle(cv, cx, cy, x0, y0, x1, y1, c, 255);
        }
    }
    let t = (1.4 * s).max(1.0);
    for i in 0..10 {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[(i + 1) % 10];
        draw_line(cv, x0, y0, x1, y1, t, c, 255);
    }
}

/// Relleno sólido de un triángulo (sin antialiasing: suficiente para iconos
/// pequeños como el relleno de la estrella de favorito).
fn fill_triangle(cv: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32, x2: f32, y2: f32, c: u32, alpha: u8) {
    let min_x = x0.min(x1).min(x2).floor().max(0.0) as i32;
    let max_x = x0.max(x1).max(x2).ceil().min(cv.w as f32) as i32;
    let min_y = y0.min(y1).min(y2).floor().max(0.0) as i32;
    let max_y = y0.max(y1).max(y2).ceil().min(cv.h as f32) as i32;
    let sign = |ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32| (ax - cx) * (by - cy) - (bx - cx) * (ay - cy);
    for py in min_y..max_y {
        for px in min_x..max_x {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let d1 = sign(fx, fy, x0, y0, x1, y1);
            let d2 = sign(fx, fy, x1, y1, x2, y2);
            let d3 = sign(fx, fy, x2, y2, x0, y0);
            let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
            let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
            if !(has_neg && has_pos) {
                blend_px(cv, px, py, c, alpha);
            }
        }
    }
}

/// Crisp outline floppy-save icon for saving back to the original PDF file.
pub fn icon_save(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: u32) {
    let t = (1.6 * s).max(1.2);
    let d = 6.8 * s;
    let bevel = 3.2 * s;
    draw_line(cv, cx - d, cy - d, cx + d - bevel, cy - d, t, c, 255);
    draw_line(cv, cx + d - bevel, cy - d, cx + d, cy - d + bevel, t, c, 255);
    draw_line(cv, cx + d, cy - d + bevel, cx + d, cy + d, t, c, 255);
    draw_line(cv, cx + d, cy + d, cx - d, cy + d, t, c, 255);
    draw_line(cv, cx - d, cy + d, cx - d, cy - d, t, c, 255);
    // Top shutter + bottom label box
    draw_line(cv, cx - d * 0.5, cy - d, cx - d * 0.5, cy - d * 0.28, t * 0.9, c, 255);
    draw_line(cv, cx - d * 0.5, cy - d * 0.28, cx + d * 0.35, cy - d * 0.28, t * 0.9, c, 255);
    draw_line(cv, cx + d * 0.35, cy - d * 0.28, cx + d * 0.35, cy - d, t * 0.9, c, 255);
    draw_line(cv, cx - d * 0.55, cy + d, cx - d * 0.55, cy + d * 0.18, t * 0.9, c, 255);
    draw_line(cv, cx - d * 0.55, cy + d * 0.18, cx + d * 0.55, cy + d * 0.18, t * 0.9, c, 255);
    draw_line(cv, cx + d * 0.55, cy + d * 0.18, cx + d * 0.55, cy + d, t * 0.9, c, 255);
}

// ----------------------------------------------------------------------
// Conversión de color HSV / RGB / HEX
// ----------------------------------------------------------------------

/// HSV (`h` en 0..360, `s` y `v` en 0..1) → 0xRRGGBB.
pub fn hsv_to_u32(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to8 = |f: f32| ((f + m).clamp(0.0, 1.0) * 255.0).round() as u32;
    (to8(r) << 16) | (to8(g) << 8) | to8(b)
}

/// 0xRRGGBB → HSV (`h` en 0..360, `s` y `v` en 0..1).
pub fn u32_to_hsv(col: u32) -> (f32, f32, f32) {
    let r = ((col >> 16) & 0xFF) as f32 / 255.0;
    let g = ((col >> 8) & 0xFF) as f32 / 255.0;
    let b = (col & 0xFF) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { d / max };
    (h, s, max)
}

pub fn u32_to_rgb_f32(col: u32) -> [f32; 3] {
    [
        ((col >> 16) & 0xFF) as f32 / 255.0,
        ((col >> 8) & 0xFF) as f32 / 255.0,
        (col & 0xFF) as f32 / 255.0,
    ]
}

pub fn format_hex(col: u32) -> String {
    format!("{:06X}", col & 0xFF_FFFF)
}

pub fn parse_hex(s: &str) -> Option<u32> {
    let clean = s.trim().trim_start_matches('#');
    if clean.len() == 6 {
        u32::from_str_radix(clean, 16).ok()
    } else if clean.len() == 3 {
        let mut chars = clean.chars();
        let r = chars.next()?.to_digit(16)?;
        let g = chars.next()?.to_digit(16)?;
        let b = chars.next()?.to_digit(16)?;
        Some(((r * 17) << 16) | ((g * 17) << 8) | (b * 17))
    } else {
        None
    }
}

/// Dibuja el cuadrado de saturación/brillo (HSV) dentro de `(x, y, w, h)`.
pub fn draw_sv_square(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, hue: f32) {
    let x0 = (x.round() as i32).max(0);
    let y0 = (y.round() as i32).max(0);
    let x1 = ((x + w).round() as i32).min(cv.w as i32);
    let y1 = ((y + h).round() as i32).min(cv.h as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let hue_col = hsv_to_u32(hue, 1.0, 1.0);
    let (hr, hg, hb) = (
        ((hue_col >> 16) & 0xFF) as f32,
        ((hue_col >> 8) & 0xFF) as f32,
        (hue_col & 0xFF) as f32,
    );
    let inv_w = 1.0 / (x1 - x0).max(1) as f32;
    let inv_h = 1.0 / (y1 - y0).max(1) as f32;
    for py in y0..y1 {
        let v = 1.0 - (py - y0) as f32 * inv_h;
        let row = &mut cv.px[py as usize * cv.w + x0 as usize..py as usize * cv.w + x1 as usize];
        for (i, p) in row.iter_mut().enumerate() {
            let s = i as f32 * inv_w;
            let r = ((255.0 + (hr - 255.0) * s) * v).round() as u32;
            let g = ((255.0 + (hg - 255.0) * s) * v).round() as u32;
            let b = ((255.0 + (hb - 255.0) * s) * v).round() as u32;
            *p = (r << 16) | (g << 8) | b;
        }
    }
}

/// Dibuja la barra horizontal de tono (Hue 0..360).
pub fn draw_hue_bar(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32) {
    let x0 = (x.round() as i32).max(0);
    let y0 = (y.round() as i32).max(0);
    let x1 = ((x + w).round() as i32).min(cv.w as i32);
    let y1 = ((y + h).round() as i32).min(cv.h as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let span = (x1 - x0).max(1) as f32;
    let cols: Vec<u32> = (0..(x1 - x0))
        .map(|i| hsv_to_u32(i as f32 / span * 360.0, 1.0, 1.0))
        .collect();
    for py in y0..y1 {
        cv.px[py as usize * cv.w + x0 as usize..py as usize * cv.w + x1 as usize].copy_from_slice(&cols);
    }
}

/// Icono de asa de arrastre (6 puntos discretos) para la barra flotante de herramientas.
/// Si `horizontal_bar` es `true`, forma 2 columnas × 3 filas; si es vertical, 3 columnas × 2 filas.
pub fn icon_grip(cv: &mut Canvas, cx: f32, cy: f32, s: f32, col: u32, horizontal_bar: bool) {
    let r = (1.6 * s).max(1.2);
    let step = 4.6 * s;
    if horizontal_bar {
        for &dx in &[-step * 0.5, step * 0.5] {
            for &dy in &[-step, 0.0, step] {
                fill_circle(cv, cx + dx, cy + dy, r, col, 210);
            }
        }
    } else {
        for &dy in &[-step * 0.5, step * 0.5] {
            for &dx in &[-step, 0.0, step] {
                fill_circle(cv, cx + dx, cy + dy, r, col, 210);
            }
        }
    }
}

/// Reduce una vista previa a miniatura suavizada (filtro de caja rápido).
pub fn downscale_thumb(src: &visor_core::engine::Bitmap, dw: u32, dh: u32) -> Vec<u32> {
    let (sw, sh) = (src.w as usize, src.h as usize);
    let (dw, dh) = (dw.max(1) as usize, dh.max(1) as usize);
    let mut out = vec![0xFFFFFFu32; dw * dh];
    if sw == 0 || sh == 0 {
        return out;
    }
    for y in 0..dh {
        let sy0 = y * sh / dh;
        let sy1 = ((y + 1) * sh / dh).max(sy0 + 1).min(sh);
        for x in 0..dw {
            let sx0 = x * sw / dw;
            let sx1 = ((x + 1) * sw / dw).max(sx0 + 1).min(sw);
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for sy in sy0..sy1 {
                let row = &src.px[sy * sw..sy * sw + sw];
                for &p in &row[sx0..sx1] {
                    r += (p >> 16) & 0xFF;
                    g += (p >> 8) & 0xFF;
                    b += p & 0xFF;
                    n += 1;
                }
            }
            if n > 0 {
                out[y * dw + x] = ((r / n) << 16) | ((g / n) << 8) | (b / n);
            }
        }
    }
    out
}
