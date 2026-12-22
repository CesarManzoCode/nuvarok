//! Dónde va cada sector del conjunto: las disposiciones de md (I-042). Todo
//! en sectores de 512 bytes; los de un miembro se cuentan desde el principio
//! de su área de datos.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::Nivel;

/// RAID0: miembros de tamaños distintos se franjean por zonas; en cada una
/// entran los que todavía tienen lugar.
#[derive(Clone, Debug)]
struct Zona {
    /// Sector del conjunto donde empieza.
    inicio: u64,
    /// Sector siguiente al último.
    fin: u64,
    /// Sector de los miembros donde empieza.
    en_miembro: u64,
    lugares: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct Geometria {
    pub nivel: Nivel,
    /// El campo de disposición del superbloque, tal cual.
    pub disposicion: u32,
    /// Sectores de franja; 0 donde no hay.
    pub trozo: u64,
    pub lugares: u32,
    /// Sectores usados de cada miembro en los niveles con redundancia.
    pub dev: u64,
    /// Sectores del conjunto.
    pub total: u64,
    // RAID10
    cerca: u64,
    lejos: u64,
    desplazado: bool,
    /// Miembros entre los que rota una copia lejana.
    grupo: u64,
    /// Sectores entre una copia lejana y la siguiente.
    paso: u64,
    // Lineal y RAID0
    zonas: Vec<Zona>,
}

/// Una fila de paridad: qué lugar tiene cada cosa.
pub struct Fila {
    pub p: u32,
    pub q: Option<u32>,
    /// El lugar de cada franja de datos, en orden lógico.
    pub datos: Vec<u32>,
    /// El lugar de cada franja de datos en la suma Q: en md se cuentan en
    /// círculo desde la que sigue a Q.
    pub orden: Vec<usize>,
}

/// Disposición 1 de RAID0: el miembro sale del sector del conjunto.
const RAID0_ORIGINAL: u32 = 1;
/// Disposición 2: sale del sector dentro de la zona.
pub const RAID0_ALTERNA: u32 = 2;

impl Geometria {
    /// `tamano` son los sectores por miembro del superbloque (niveles con
    /// redundancia); `areas`, los sectores de datos de cada lugar (lineal y
    /// RAID0).
    pub fn nueva(nivel: Nivel, disposicion: u32, trozo: u64, lugares: u32, tamano: u64, areas: &[u64]) -> Result<Geometria, String> {
        let n = u64::from(lugares);
        let mut g = Geometria { nivel, disposicion, trozo, lugares, dev: tamano, total: 0, cerca: 1, lejos: 1, desplazado: false, grupo: n, paso: 0, zonas: Vec::new() };
        let minimo = match nivel {
            Nivel::Lineal | Nivel::Raid0 | Nivel::Raid1 => 1,
            Nivel::Raid10 | Nivel::Raid4 | Nivel::Raid5 => 2,
            Nivel::Raid6 => 4,
        };
        if lugares < minimo || lugares > crate::superbloque::MAX_NUMEROS {
            return Err(format!("{:?} pide de {} a {} miembros, no {}", nivel, minimo, crate::superbloque::MAX_NUMEROS, lugares));
        }
        let franjeado = matches!(nivel, Nivel::Raid0 | Nivel::Raid10 | Nivel::Raid4 | Nivel::Raid5 | Nivel::Raid6);
        if franjeado && (trozo < 8 || !trozo.is_power_of_two()) {
            return Err(format!("la franja de {} sectores no es una potencia de dos de al menos 4 KiB", trozo));
        }
        match nivel {
            Nivel::Lineal => {
                for (lugar, area) in areas.iter().enumerate() {
                    let usa = if trozo > 0 { area / trozo * trozo } else { *area };
                    g.zonas.push(Zona { inicio: g.total, fin: g.total + usa, en_miembro: 0, lugares: vec![lugar as u32] });
                    g.total += usa;
                }
                g.dev = 0;
            }
            Nivel::Raid0 => {
                let usa: Vec<u64> = areas.iter().map(|a| a / trozo * trozo).collect();
                let mut desde = 0;
                loop {
                    let presentes: Vec<u32> = (0..lugares).filter(|&l| usa[l as usize] > desde).collect();
                    let Some(hasta) = presentes.iter().map(|&l| usa[l as usize]).min() else { break };
                    let largo = (hasta - desde) * presentes.len() as u64;
                    g.zonas.push(Zona { inicio: g.total, fin: g.total + largo, en_miembro: desde, lugares: presentes });
                    g.total += largo;
                    desde = hasta;
                }
                // Con una sola zona (o segunda zona de un miembro) las dos
                // disposiciones coinciden; si no, hay que saber cuál es.
                let da_igual = g.zonas.len() < 2 || g.zonas[1].lugares.len() == 1;
                if !da_igual && disposicion != RAID0_ORIGINAL && disposicion != RAID0_ALTERNA {
                    return Err(String::from("RAID0 con miembros de distinto tamaño sin decir su disposición (original o alterna)"));
                }
                g.dev = 0;
            }
            Nivel::Raid1 => g.total = tamano,
            Nivel::Raid4 | Nivel::Raid5 | Nivel::Raid6 => {
                let paridades = if nivel == Nivel::Raid6 { 2 } else { 1 };
                if nivel == Nivel::Raid4 && disposicion != 0 {
                    return Err(format!("disposición {} en RAID4", disposicion));
                }
                if nivel != Nivel::Raid4 && disposicion > 3 {
                    return Err(format!("disposición de paridad {}: solo se admiten las izquierda y derecha, simétrica y asimétrica", disposicion));
                }
                g.dev = tamano / trozo * trozo;
                g.total = g.dev * (n - paridades);
            }
            Nivel::Raid10 => {
                g.cerca = u64::from(disposicion & 0xff);
                g.lejos = u64::from((disposicion >> 8) & 0xff);
                g.desplazado = disposicion & 0x1_0000 != 0;
                if g.cerca == 0 || g.lejos == 0 || g.cerca * g.lejos > n || disposicion >> 19 != 0 {
                    return Err(format!("disposición de RAID10 {:#x} inválida para {} miembros", disposicion, n));
                }
                if g.cerca > 1 && g.lejos > 1 {
                    return Err(format!("disposición de RAID10 {:#x}: copias cercanas y lejanas a la vez", disposicion));
                }
                g.grupo = match disposicion >> 17 {
                    0 => n,
                    1 => n / g.lejos,
                    2 => g.lejos * g.cerca,
                    _ => return Err(format!("disposición de RAID10 {:#x} desconocida", disposicion)),
                };
                if g.grupo < g.lejos.max(1) || g.grupo > n {
                    return Err(format!("disposición de RAID10 {:#x}: grupos de {} miembros", disposicion, g.grupo));
                }
                // Las mismas cuentas, en el mismo orden, que md: de ellas
                // depende dónde caen las copias lejanas.
                let franjas = tamano / trozo / g.lejos * n / g.cerca;
                let usadas = (franjas * g.cerca * g.lejos).div_ceil(n);
                g.dev = usadas * trozo;
                g.paso = if g.desplazado { trozo } else { usadas / g.lejos * trozo };
                g.total = usadas / g.lejos * n / g.cerca * trozo;
            }
        }
        if g.total == 0 {
            return Err(String::from("no queda ningún sector de datos"));
        }
        Ok(g)
    }

    /// Sectores que recorren la sincronización y el mapa de bits: en RAID10
    /// los del conjunto, en los demás niveles los de un miembro.
    pub fn espacio_sinc(&self) -> u64 {
        match self.nivel {
            Nivel::Raid10 => self.total,
            Nivel::Lineal | Nivel::Raid0 => 0,
            _ => self.dev,
        }
    }

    /// Franjas de datos por fila de paridad.
    pub fn datos_por_fila(&self) -> u64 {
        u64::from(self.lugares) - if self.nivel == Nivel::Raid6 { 2 } else { 1 }
    }

    pub fn con_paridad(&self) -> bool {
        matches!(self.nivel, Nivel::Raid4 | Nivel::Raid5 | Nivel::Raid6)
    }

    /// Para los niveles sin paridad: cuántos sectores seguidos desde `s`
    /// (hasta `max`) caen juntos y dónde está cada copia.
    pub fn tramo(&self, s: u64, max: u64) -> (u64, Vec<(u32, u64)>) {
        match self.nivel {
            Nivel::Raid1 => (max, (0..self.lugares).map(|l| (l, s)).collect()),
            Nivel::Lineal | Nivel::Raid0 => {
                let z = match self.zonas.iter().find(|z| s < z.fin) {
                    Some(z) => z,
                    None => return (max, Vec::new()),
                };
                let rel = s - z.inicio;
                if self.nivel == Nivel::Lineal {
                    return (max.min(z.fin - s), vec![(z.lugares[0], rel)]);
                }
                let n = z.lugares.len() as u64;
                let dentro = s % self.trozo;
                let contada = if self.disposicion == RAID0_ORIGINAL { s } else { rel };
                let lugar = z.lugares[((contada / self.trozo) % n) as usize];
                let en = z.en_miembro + rel / (self.trozo * n) * self.trozo + dentro;
                (max.min(self.trozo - dentro), vec![(lugar, en)])
            }
            _ => {
                let dentro = s % self.trozo;
                let copias = self.copias(s / self.trozo).into_iter().map(|(l, en)| (l, en + dentro)).collect();
                (max.min(self.trozo - dentro), copias)
            }
        }
    }

    /// RAID10: el miembro siguiente para una copia lejana.
    fn correr(&self, d: u64) -> u64 {
        let n = u64::from(self.lugares);
        let grupo = self.grupo;
        let ultimo = (n / grupo - 1) * grupo;
        let siguiente = d + self.cerca;
        if n % grupo != 0 && siguiente > ultimo {
            (siguiente - ultimo) % (grupo + n % grupo) + ultimo
        } else {
            siguiente % grupo + grupo * (d / grupo)
        }
    }

    /// Dónde están las copias de la franja `c` de un RAID10.
    fn copias(&self, c: u64) -> Vec<(u32, u64)> {
        let n = u64::from(self.lugares);
        let indice = c * self.cerca;
        let mut d = indice % n;
        let mut en = indice / n * if self.desplazado { self.lejos } else { 1 } * self.trozo;
        let mut v = Vec::with_capacity((self.cerca * self.lejos) as usize);
        for _ in 0..self.cerca {
            let (mut dl, mut enl) = (d, en);
            v.push((dl as u32, enl));
            for _ in 1..self.lejos {
                dl = self.correr(dl);
                enl += self.paso;
                v.push((dl as u32, enl));
            }
            d += 1;
            if d >= n {
                d = 0;
                en += self.trozo;
            }
        }
        v
    }

    /// RAID10: qué sector del conjunto está en el sector `en` del miembro del
    /// lugar `lugar`; `None` si ese sitio no guarda nada.
    pub fn inverso(&self, lugar: u32, en: u64) -> Option<u64> {
        let n = u64::from(self.lugares);
        let fila = en / self.trozo;
        let franja = if self.lejos == 1 {
            (fila * n + u64::from(lugar)) / self.cerca
        } else {
            let (copia, base) = if self.desplazado {
                (fila % self.lejos, fila / self.lejos)
            } else {
                let filas = self.paso / self.trozo;
                (fila / filas, fila % filas)
            };
            if copia >= self.lejos {
                return None;
            }
            let primero = (0..n).find(|&d| (0..copia).fold(d, |d, _| self.correr(d)) == u64::from(lugar))?;
            base * n + primero
        };
        let s = franja * self.trozo + en % self.trozo;
        (s < self.total).then_some(s)
    }

    pub fn fila(&self, r: u64) -> Fila {
        let n = u64::from(self.lugares);
        let nd = self.datos_por_fila();
        let giro = r % n;
        let simetrica = self.disposicion & 2 != 0;
        let derecha = self.disposicion & 1 != 0;
        let (p, q) = match self.nivel {
            Nivel::Raid4 => (n - 1, None),
            Nivel::Raid6 => {
                let p = if derecha { giro } else { n - 1 - giro };
                (p, Some((p + 1) % n))
            }
            _ => (if derecha { giro } else { n - 1 - giro }, None),
        };
        let datos: Vec<u32> = (0..nd)
            .map(|k| {
                let lugar = match (self.nivel, simetrica) {
                    (Nivel::Raid4, _) => k,
                    (Nivel::Raid6, true) => (p + 2 + k) % n,
                    (Nivel::Raid6, false) if p == n - 1 => k + 1,
                    (Nivel::Raid6, false) => k + if k >= p { 2 } else { 0 },
                    (_, true) => (p + 1 + k) % n,
                    (_, false) => k + u64::from(k >= p),
                };
                lugar as u32
            })
            .collect();
        let mut orden = vec![0usize; datos.len()];
        if let Some(q) = q {
            let mut i = 0;
            for j in 1..=n {
                let lugar = ((q + j) % n) as u32;
                if let Some(k) = datos.iter().position(|&d| d == lugar) {
                    orden[k] = i;
                    i += 1;
                }
            }
        }
        Fila { p: p as u32, q: q.map(|q| q as u32), datos, orden }
    }

    /// Si con esos lugares vacíos todos los datos se pueden seguir leyendo.
    pub fn recuperable(&self, faltan: &[bool]) -> bool {
        let cuantos = faltan.iter().filter(|f| **f).count();
        match self.nivel {
            Nivel::Lineal | Nivel::Raid0 => cuantos == 0,
            Nivel::Raid1 => cuantos < faltan.len(),
            Nivel::Raid4 | Nivel::Raid5 => cuantos <= 1,
            Nivel::Raid6 => cuantos <= 2,
            // El dibujo de las copias se repite cada tantas franjas como miembros.
            Nivel::Raid10 => (0..u64::from(self.lugares)).all(|c| self.copias(c).iter().any(|(l, _)| !faltan[*l as usize])),
        }
    }

    /// Si con esos lugares vacíos una fila a medio escribir puede rearmar mal
    /// datos que no se estaban escribiendo (el hueco de escritura).
    pub fn hay_hueco(&self, faltan: &[bool]) -> bool {
        match self.nivel {
            // En RAID4 perder solo la paridad no rearma nada.
            Nivel::Raid4 => faltan[..faltan.len() - 1].iter().any(|f| *f),
            Nivel::Raid5 | Nivel::Raid6 => faltan.iter().any(|f| *f),
            _ => false,
        }
    }
}
