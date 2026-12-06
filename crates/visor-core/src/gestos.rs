//! Gestos táctiles, sin plataforma: con los dedos que se apoyan, mueven y
//! levantan, decide si es un toque, un doble toque, una pulsación larga, un
//! arrastre (desplazar) o un pellizco (zoom). Lo usan la tablet y el móvil; en
//! el escritorio la pantalla táctil también.
//!
//! El tiempo va en segundos (cualquier origen): así se puede probar sin reloj.

/// Lo que hay que hacer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gesture {
    /// Desplazar la vista: lo que hay que sumar al desplazamiento (en
    /// píxeles; un dedo que va a la derecha da `dx` negativo).
    Pan { dx: f64, dy: f64 },
    /// Zoom por `factor` alrededor de (cx, cy).
    Zoom { factor: f64, cx: f64, cy: f64 },
    Tap { x: f64, y: f64 },
    DoubleTap { x: f64, y: f64 },
    LongPress { x: f64, y: f64 },
    /// Se levantó el dedo tras un arrastre rápido: seguir deslizando con
    /// esta velocidad (píxeles por segundo, en el sentido del desplazamiento).
    Fling { vx: f64, vy: f64 },
}

/// Cuánto puede moverse un dedo (en píxeles por cada unidad de escala de la
/// pantalla) sin dejar de ser un toque.
const SLOP: f64 = 9.0;
/// Tiempo máximo de un toque y entre los dos de un doble toque.
const TAP_TIME: f64 = 0.45;
const DOUBLE_TIME: f64 = 0.32;
/// A partir de aquí, apoyar sin mover es una pulsación larga.
const LONG_TIME: f64 = 0.55;
/// Velocidad mínima para seguir deslizando al soltar (px/s por escala).
const FLING_MIN: f64 = 350.0;

#[derive(Clone, Copy, Debug)]
struct Finger {
    id: u64,
    x: f64,
    y: f64,
}

pub struct Gestures {
    /// Píxeles por punto lógico de la pantalla (densidad).
    scale: f64,
    fingers: Vec<Finger>,
    /// Primer dedo: dónde y cuándo se apoyó.
    start: Option<(f64, f64, f64)>,
    /// Ya no puede ser un toque (se movió, hubo dos dedos o pasó el tiempo).
    moved: bool,
    long_fired: bool,
    /// Último toque (para el doble toque).
    last_tap: Option<(f64, f64, f64)>,
    /// Pellizco en curso: distancia y centro de los dos dedos.
    pinch: Option<(f64, f64, f64)>,
    /// Últimas posiciones del arrastre (tiempo, x, y), para la velocidad.
    track: Vec<(f64, f64, f64)>,
}

impl Gestures {
    pub fn new(scale: f64) -> Gestures {
        Gestures {
            scale: scale.max(0.5),
            fingers: Vec::new(),
            start: None,
            moved: false,
            long_fired: false,
            last_tap: None,
            pinch: None,
            track: Vec::new(),
        }
    }

    pub fn set_scale(&mut self, scale: f64) {
        self.scale = scale.max(0.5);
    }

    /// Hay algún dedo apoyado.
    pub fn active(&self) -> bool {
        !self.fingers.is_empty()
    }

    /// Hay un gesto de pellizco activo (2 o más dedos sobre la pantalla).
    pub fn pinching(&self) -> bool {
        self.fingers.len() >= 2
    }

    fn two(&self) -> Option<(f64, f64, f64)> {
        let (a, b) = (self.fingers.first()?, self.fingers.get(1)?);
        Some(((a.x - b.x).hypot(a.y - b.y), (a.x + b.x) / 2.0, (a.y + b.y) / 2.0))
    }

    /// Se apoya un dedo.
    pub fn down(&mut self, id: u64, x: f64, y: f64, t: f64) -> Vec<Gesture> {
        self.fingers.retain(|f| f.id != id);
        self.fingers.push(Finger { id, x, y });
        match self.fingers.len() {
            1 => {
                self.start = Some((x, y, t));
                self.moved = false;
                self.long_fired = false;
                self.track = vec![(t, x, y)];
            }
            _ => {
                // Dos dedos: pellizco (y ya no es un toque).
                self.moved = true;
                self.pinch = self.two();
                self.track.clear();
            }
        }
        Vec::new()
    }

    /// Se mueve un dedo.
    pub fn moved(&mut self, id: u64, x: f64, y: f64, t: f64) -> Vec<Gesture> {
        let Some(i) = self.fingers.iter().position(|f| f.id == id) else { return Vec::new() };
        let old = self.fingers[i];
        self.fingers[i].x = x;
        self.fingers[i].y = y;
        let mut out = Vec::new();
        if self.fingers.len() >= 2 {
            if let (Some((d0, cx0, cy0)), Some((d1, cx1, cy1))) = (self.pinch, self.two()) {
                if d0 > 1.0 && d1 > 1.0 && (d1 / d0 - 1.0).abs() > 1e-6 {
                    out.push(Gesture::Zoom { factor: d1 / d0, cx: cx1, cy: cy1 });
                }
                if (cx1 - cx0).abs() > 0.0 || (cy1 - cy0).abs() > 0.0 {
                    out.push(Gesture::Pan { dx: cx0 - cx1, dy: cy0 - cy1 });
                }
                self.pinch = Some((d1, cx1, cy1));
            }
            return out;
        }
        if !self.moved {
            let Some((sx, sy, _)) = self.start else { return out };
            if (x - sx).hypot(y - sy) <= SLOP * self.scale {
                return out;
            }
            // Empieza el arrastre: desde donde se apoyó (sin salto).
            self.moved = true;
            out.push(Gesture::Pan { dx: sx - x, dy: sy - y });
        } else {
            out.push(Gesture::Pan { dx: old.x - x, dy: old.y - y });
        }
        self.track.push((t, x, y));
        self.track.retain(|p| t - p.0 <= 0.1);
        out
    }

    /// Se levanta un dedo.
    pub fn up(&mut self, id: u64, x: f64, y: f64, t: f64) -> Vec<Gesture> {
        let was = self.fingers.len();
        self.fingers.retain(|f| f.id != id);
        let mut out = Vec::new();
        if was >= 2 {
            // Del pellizco queda un dedo: sigue arrastrando, pero no es toque.
            self.pinch = None;
            if let Some(f) = self.fingers.first() {
                self.start = Some((f.x, f.y, t));
                self.track = vec![(t, f.x, f.y)];
            }
            return out;
        }
        if !self.fingers.is_empty() {
            return out;
        }
        if !self.moved && !self.long_fired {
            if let Some((_, _, t0)) = self.start {
                if t - t0 <= TAP_TIME {
                    let double = self.last_tap.is_some_and(|(lx, ly, lt)| {
                        t - lt <= DOUBLE_TIME && (x - lx).hypot(y - ly) <= 3.0 * SLOP * self.scale
                    });
                    if double {
                        self.last_tap = None;
                        out.push(Gesture::DoubleTap { x, y });
                    } else {
                        self.last_tap = Some((x, y, t));
                        out.push(Gesture::Tap { x, y });
                    }
                }
            }
        } else if self.moved {
            // Velocidad de los últimos 100 ms.
            self.track.push((t, x, y));
            self.track.retain(|p| t - p.0 <= 0.1);
            if let (Some(a), Some(b)) = (self.track.first(), self.track.last()) {
                let dt = b.0 - a.0;
                if dt > 0.01 {
                    let (vx, vy) = ((a.1 - b.1) / dt, (a.2 - b.2) / dt);
                    if vx.hypot(vy) >= FLING_MIN * self.scale {
                        out.push(Gesture::Fling { vx, vy });
                    }
                }
            }
        }
        self.start = None;
        self.track.clear();
        out
    }

    /// El sistema canceló el toque (p. ej. un gesto suyo).
    pub fn cancel(&mut self) {
        self.fingers.clear();
        self.pinch = None;
        self.start = None;
        self.moved = true;
        self.track.clear();
    }

    /// Llamar de vez en cuando con un dedo apoyado: detecta la pulsación larga.
    pub fn poll(&mut self, t: f64) -> Option<Gesture> {
        if self.fingers.len() != 1 || self.moved || self.long_fired {
            return None;
        }
        let (x, y, t0) = self.start?;
        if t - t0 >= LONG_TIME {
            self.long_fired = true;
            return Some(Gesture::LongPress { x, y });
        }
        None
    }

    /// Cuándo hay que volver a llamar a `poll` (None: no hace falta).
    pub fn next_poll(&self) -> Option<f64> {
        if self.fingers.len() != 1 || self.moved || self.long_fired {
            return None;
        }
        self.start.map(|(_, _, t0)| t0 + LONG_TIME)
    }
}

/// Deslizamiento que se va frenando tras soltar un arrastre rápido.
#[derive(Clone, Copy, Debug)]
pub struct Fling {
    vx: f64,
    vy: f64,
    last: f64,
}

impl Fling {
    pub fn new(vx: f64, vy: f64, t: f64) -> Fling {
        Fling { vx, vy, last: t }
    }

    /// Cuánto desplazar ahora; None cuando ya se ha parado.
    pub fn step(&mut self, t: f64) -> Option<(f64, f64)> {
        let dt = (t - self.last).clamp(0.0, 0.05);
        self.last = t;
        let d = (self.vx * dt, self.vy * dt);
        // Frena de forma exponencial (como en los móviles): ~1/3 por cada 0,3 s.
        let k = (-dt * 3.5).exp();
        self.vx *= k;
        self.vy *= k;
        (self.vx.hypot(self.vy) > 20.0).then_some(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toque_y_doble_toque() {
        let mut g = Gestures::new(1.0);
        g.down(1, 100.0, 100.0, 0.0);
        assert_eq!(g.up(1, 101.0, 100.0, 0.1), [Gesture::Tap { x: 101.0, y: 100.0 }]);
        g.down(1, 104.0, 102.0, 0.25);
        assert_eq!(g.up(1, 104.0, 102.0, 0.3), [Gesture::DoubleTap { x: 104.0, y: 102.0 }]);
        // Un tercero ya es un toque nuevo.
        g.down(1, 104.0, 102.0, 0.4);
        assert_eq!(g.up(1, 104.0, 102.0, 0.45), [Gesture::Tap { x: 104.0, y: 102.0 }]);
        // Dos toques lejos no son doble toque.
        g.down(1, 400.0, 400.0, 2.0);
        g.up(1, 400.0, 400.0, 2.05);
        g.down(1, 10.0, 10.0, 2.15);
        assert_eq!(g.up(1, 10.0, 10.0, 2.2), [Gesture::Tap { x: 10.0, y: 10.0 }]);
    }

    #[test]
    fn arrastrar_desplaza_sin_saltos_y_no_es_toque() {
        let mut g = Gestures::new(2.0);
        g.down(7, 100.0, 100.0, 0.0);
        // Dentro del margen (9 × 2 px): nada.
        assert!(g.moved(7, 110.0, 100.0, 0.02).is_empty());
        // Fuera: desplaza todo lo movido desde el principio.
        assert_eq!(g.moved(7, 130.0, 100.0, 0.04), [Gesture::Pan { dx: -30.0, dy: 0.0 }]);
        assert_eq!(g.moved(7, 130.0, 90.0, 0.06), [Gesture::Pan { dx: 0.0, dy: 10.0 }]);
        // Soltar despacio: ni toque ni deslizamiento.
        assert!(g.up(7, 130.0, 90.0, 1.0).is_empty());
    }

    #[test]
    fn soltar_rapido_sigue_deslizando_y_frena() {
        let mut g = Gestures::new(1.0);
        g.down(1, 500.0, 500.0, 0.0);
        let mut t = 0.0;
        let mut y = 500.0;
        for _ in 0..6 {
            t += 0.016;
            y -= 25.0; // dedo hacia arriba: el documento baja (dy > 0)
            g.moved(1, 500.0, y, t);
        }
        let out = g.up(1, 500.0, y, t + 0.016);
        let Some(Gesture::Fling { vx, vy }) = out.first().copied() else { panic!("{out:?}") };
        assert!(vx.abs() < 1.0 && vy > 1000.0, "{vx} {vy}");
        let mut f = Fling::new(vx, vy, 0.0);
        let mut total = 0.0;
        let mut steps = 0;
        let mut t = 0.0;
        while let Some((_, dy)) = f.step(t + 0.016) {
            t += 0.016;
            total += dy;
            steps += 1;
            assert!(steps < 1000);
        }
        assert!(total > 200.0 && steps > 20, "{total} {steps}");
    }

    #[test]
    fn pellizco_hace_zoom_en_el_centro() {
        let mut g = Gestures::new(1.0);
        g.down(1, 100.0, 200.0, 0.0);
        g.down(2, 300.0, 200.0, 0.01);
        // Separar los dedos: el doble de distancia.
        let out = g.moved(2, 500.0, 200.0, 0.05);
        let z = out.iter().find_map(|e| match e {
            Gesture::Zoom { factor, cx, cy } => Some((*factor, *cx, *cy)),
            _ => None,
        });
        assert_eq!(z, Some((2.0, 300.0, 200.0)));
        // El centro se movió 100 px a la derecha: también desplaza.
        assert!(out.contains(&Gesture::Pan { dx: -100.0, dy: 0.0 }));
        // Levantar un dedo y luego el otro: nada de toques.
        assert!(g.up(2, 500.0, 200.0, 0.1).is_empty());
        assert!(g.up(1, 100.0, 200.0, 0.12).is_empty());
    }

    #[test]
    fn pulsacion_larga() {
        let mut g = Gestures::new(1.0);
        g.down(1, 50.0, 60.0, 0.0);
        assert_eq!(g.next_poll(), Some(LONG_TIME));
        assert_eq!(g.poll(0.3), None);
        assert_eq!(g.poll(0.6), Some(Gesture::LongPress { x: 50.0, y: 60.0 }));
        assert_eq!(g.poll(0.9), None, "una sola vez");
        // Y al soltar no es además un toque.
        assert!(g.up(1, 50.0, 60.0, 1.0).is_empty());
    }
}
