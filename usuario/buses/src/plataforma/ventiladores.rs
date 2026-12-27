//! Cuánto tiene que girar cada ventilador.
//!
//! Piden: las zonas térmicas del ACPI (`_ACx`/`_ALx`, el enfriamiento activo,
//! que es tarea del sistema), y el usuario (un valor fijo o una curva sobre un
//! sensor). Gana lo que pida más. Un ventilador que nadie pide queda en manos
//! del firmware.
//!
//! Protección: el sensor de una curva que no se puede leer la suspende; cerca de
//! la temperatura crítica, todo al máximo; y una zona ilegible que ya había
//! encendido sus ventiladores los pone al máximo.

use alloc::vec::Vec;

use controlador::familias::plataforma::Zona;

/// Sin crítica declarada, desde aquí todo al máximo.
const MAXIMA_MC: i32 = 90_000;
/// Cuánto antes de la crítica.
const MARGEN_MC: i32 = 5_000;
/// Cuánto tiene que bajar de un punto de la zona para soltarlo.
const HISTERESIS_MC: i32 = 3_000;
/// Puntos de una curva como mucho.
const PUNTOS: usize = 16;

/// Una curva del usuario: a cada temperatura, un porcentaje; entre dos puntos,
/// en proporción.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Curva {
    /// La parte que se mira: un sensor de temperatura o una zona.
    pub sensor: u32,
    /// Milésimas de °C y porcentaje.
    pub puntos: Vec<(i32, u8)>,
}

impl Curva {
    /// La ordena; `false` si no sirve.
    pub fn preparar(&mut self) -> bool {
        self.puntos.sort_unstable_by_key(|p| p.0);
        self.puntos.dedup_by_key(|p| p.0);
        !self.puntos.is_empty() && self.puntos.len() <= PUNTOS && self.puntos.iter().all(|p| p.1 <= 100)
    }

    pub fn en(&self, mc: i32) -> u8 {
        let Some(primero) = self.puntos.first() else { return 100 };
        if mc <= primero.0 {
            return primero.1;
        }
        for par in self.puntos.windows(2) {
            let ((t0, p0), (t1, p1)) = (par[0], par[1]);
            if mc <= t1 {
                let parte = i64::from(mc - t0) * (i64::from(p1) - i64::from(p0)) / i64::from(t1.saturating_sub(t0).max(1));
                return (i64::from(p0) + parte).clamp(0, 100) as u8;
            }
        }
        self.puntos.last().map_or(100, |p| p.1)
    }
}

/// Lo que el usuario pidió para uno.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pedido {
    Fijo(u8),
    Curva(Curva),
}

/// Lo que se sabe de una temperatura.
#[derive(Clone, Copy, Debug, Default)]
pub struct Temperatura {
    pub actual_mc: Option<i32>,
    pub critica_mc: Option<i32>,
}

impl Temperatura {
    fn peligro(&self) -> bool {
        let tope = self.critica_mc.map_or(MAXIMA_MC, |c| c.saturating_sub(MARGEN_MC));
        self.actual_mc.is_some_and(|t| t >= tope)
    }
}

struct Uno {
    id: u32,
    /// Su ruta del ACPI, con la que lo nombran las zonas.
    ruta: alloc::string::String,
    pedido: Option<Pedido>,
    /// Lo último que se le mandó: `Some(None)` es «al firmware».
    aplicado: Option<Option<u8>>,
}

struct DeZona {
    id: u32,
    /// Qué puntos están encendidos, en el orden de `Zona::activas`.
    encendidos: Vec<bool>,
    zona: Zona,
}

#[derive(Default)]
pub struct Control {
    ventiladores: Vec<Uno>,
    zonas: Vec<DeZona>,
}

impl Control {
    /// `ruta` ya normalizada (`controlador::remoto::acpi::normal`), o vacía.
    pub fn agregar(&mut self, id: u32, ruta: alloc::string::String) {
        self.ventiladores.push(Uno { id, ruta, pedido: None, aplicado: None });
    }

    /// Olvida las partes que cumplan `es`.
    pub fn quitar(&mut self, es: impl Fn(u32) -> bool) {
        self.ventiladores.retain(|v| !es(v.id));
        self.zonas.retain(|z| !es(z.id));
    }

    pub fn es_ventilador(&self, id: u32) -> bool {
        self.ventiladores.iter().any(|v| v.id == id)
    }

    pub fn pedir(&mut self, id: u32, pedido: Option<Pedido>) -> bool {
        let Some(v) = self.ventiladores.iter_mut().find(|v| v.id == id) else { return false };
        v.pedido = pedido;
        true
    }

    pub fn pedido(&self, id: u32) -> Option<&Pedido> {
        self.ventiladores.iter().find(|v| v.id == id).and_then(|v| v.pedido.as_ref())
    }

    /// Lo último que dijo una zona.
    pub fn zona(&mut self, id: u32, zona: Zona) {
        match self.zonas.iter_mut().find(|z| z.id == id) {
            Some(z) => {
                // Sin poder leerla se conserva lo que pedía.
                if zona.temperatura_mc.is_none() {
                    z.zona.temperatura_mc = None;
                } else {
                    z.encendidos.resize(zona.activas.len(), false);
                    z.zona = zona;
                }
            }
            None => self.zonas.push(DeZona { id, encendidos: alloc::vec![false; zona.activas.len()], zona }),
        }
    }

    /// Las partes que hay que leer para decidir: las zonas con ventiladores y los
    /// sensores de las curvas.
    pub fn por_leer(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.zonas.iter().filter(|z| !z.zona.activas.is_empty()).map(|z| z.id).collect();
        for u in &self.ventiladores {
            if let Some(Pedido::Curva(c)) = &u.pedido
                && !v.contains(&c.sensor)
            {
                v.push(c.sensor);
            }
        }
        v
    }

    /// Si hay que volver a mirar cada tanto.
    pub fn vigila(&self) -> bool {
        self.zonas.iter().any(|z| !z.zona.activas.is_empty()) || self.ventiladores.iter().any(|v| v.pedido.is_some())
    }

    /// Cada ventilador cuyo valor cambió, con el nuevo (`None`: al firmware).
    /// Cada cambio se confirma con `aplicado`.
    pub fn decidir(&mut self, temperatura: impl Fn(u32) -> Temperatura) -> Vec<(u32, Option<u8>)> {
        let mut peligro = false;
        // Lo que piden las zonas, por ruta. Una ruta nombrada queda siempre a cargo
        // del sistema: sin nadie más que la encienda, apagada.
        let mut de_zonas: Vec<(&str, u8)> = Vec::new();
        for z in &mut self.zonas {
            let t = z.zona.temperatura_mc;
            peligro |= Temperatura { actual_mc: t, critica_mc: z.zona.critica_mc }.peligro();
            let cuantos = z.zona.activas.len();
            for (i, (nivel, encendido)) in z.zona.activas.iter().zip(&mut z.encendidos).enumerate() {
                let pide = match t {
                    Some(t) => {
                        let piso = if *encendido { nivel.temperatura_mc.saturating_sub(HISTERESIS_MC) } else { nivel.temperatura_mc };
                        *encendido = t >= piso;
                        // El más caliente, al máximo; los demás, en proporción.
                        if *encendido { ((cuantos - i) * 100 / cuantos.max(1)) as u8 } else { 0 }
                    }
                    None if *encendido => 100,
                    None => 0,
                };
                for ruta in &nivel.ventiladores {
                    match de_zonas.iter_mut().find(|(r, _)| r == ruta) {
                        Some(x) => x.1 = x.1.max(pide),
                        None => de_zonas.push((ruta, pide)),
                    }
                }
            }
        }
        let mut cambios = Vec::new();
        for v in &self.ventiladores {
            let usuario = match &v.pedido {
                None => None,
                Some(Pedido::Fijo(p)) => Some(*p),
                Some(Pedido::Curva(c)) => {
                    let t = temperatura(c.sensor);
                    peligro |= t.peligro();
                    t.actual_mc.map(|mc| if t.peligro() { 100 } else { c.en(mc) })
                }
            };
            let zona = de_zonas.iter().find(|(r, _)| !v.ruta.is_empty() && *r == v.ruta).map(|x| x.1);
            let mut quiere = usuario.max(zona);
            if peligro && (quiere.is_some() || v.pedido.is_some()) {
                quiere = Some(100);
            }
            if v.aplicado != Some(quiere) && (quiere.is_some() || v.aplicado.is_some()) {
                cambios.push((v.id, quiere));
            }
        }
        cambios
    }

    pub fn aplicado(&mut self, id: u32, valor: Option<u8>) {
        if let Some(v) = self.ventiladores.iter_mut().find(|v| v.id == id) {
            v.aplicado = Some(valor);
        }
    }

    /// Los que el sistema tiene en sus manos, para devolverlos al dormir. Al
    /// despertar se vuelven a mandar.
    pub fn soltar_todos(&mut self) -> Vec<u32> {
        self.ventiladores.iter_mut().filter_map(|v| v.aplicado.take().flatten().map(|_| v.id)).collect()
    }
}
