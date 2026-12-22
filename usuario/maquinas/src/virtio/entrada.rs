//! virtio-input: un teclado, un ratón relativo o una tableta (puntero de
//! posición absoluta). Los eventos usan los códigos de evdev que define la
//! especificación.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use super::cola::Cadena;
use super::transporte::{Colas, Modelo, Transporte};
use super::Falla;

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_REL: u16 = 2;
pub const EV_ABS: u16 = 3;
pub const EV_LED: u16 = 0x11;
pub const EV_REP: u16 = 0x14;
pub const REL_X: u16 = 0;
pub const REL_Y: u16 = 1;
pub const REL_RUEDA_HORIZONTAL: u16 = 6;
pub const REL_RUEDA: u16 = 8;
pub const ABS_X: u16 = 0;
pub const ABS_Y: u16 = 1;
pub const BOTON_IZQUIERDO: u16 = 0x110;
pub const BOTON_DERECHO: u16 = 0x111;
pub const BOTON_MEDIO: u16 = 0x112;
pub const BOTON_LADO: u16 = 0x113;
pub const BOTON_EXTRA: u16 = 0x114;

/// El mayor valor de cada eje de la tableta.
pub const MAXIMO_ABSOLUTO: u32 = 0x7FFF;
const ULTIMA_TECLA: u16 = 248;
/// Grupos de eventos que esperan búferes.
const MAXIMO_EN_ESPERA: usize = 512;

const SEL_NOMBRE: u8 = 1;
const SEL_SERIE: u8 = 2;
const SEL_IDENTIDAD: u8 = 3;
const SEL_PROPIEDADES: u8 = 0x10;
const SEL_EVENTOS: u8 = 0x11;
const SEL_EJE: u8 = 0x12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Teclado,
    Raton,
    Tableta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Evento {
    pub tipo: u16,
    pub codigo: u16,
    pub valor: u32,
}

pub struct Entrada {
    clase: Clase,
    seleccion: u8,
    subseleccion: u8,
    /// Cada grupo se entrega entero y termina en una sincronización.
    en_espera: VecDeque<Vec<Evento>>,
    /// Luces encendidas: bit 0 números, 1 mayúsculas, 2 desplazamiento.
    luces: u8,
    descartados: u64,
}

impl Entrada {
    pub fn nueva(clase: Clase) -> Entrada {
        Entrada { clase, seleccion: 0, subseleccion: 0, en_espera: VecDeque::new(), luces: 0, descartados: 0 }
    }

    pub fn luces(&self) -> u8 {
        self.luces
    }

    /// Grupos que no se pudieron guardar.
    pub fn descartados(&self) -> u64 {
        self.descartados
    }

    /// La respuesta al par (selección, subselección) de la configuración.
    fn dato(&self) -> Vec<u8> {
        let bits = |codigos: &[u16]| {
            let mut mapa = vec![0u8; codigos.iter().max().map_or(0, |&m| usize::from(m) / 8 + 1)];
            for &c in codigos {
                mapa[usize::from(c) / 8] |= 1 << (c % 8);
            }
            mapa
        };
        match (self.seleccion, self.subseleccion) {
            (SEL_NOMBRE, 0) => match self.clase {
                Clase::Teclado => b"Nuvarok teclado virtual".to_vec(),
                Clase::Raton => "Nuvarok ratón virtual".as_bytes().to_vec(),
                Clase::Tableta => b"Nuvarok tableta virtual".to_vec(),
            },
            (SEL_SERIE, 0) => b"0".to_vec(),
            // Bus virtual (6), fabricante, producto y versión.
            (SEL_IDENTIDAD, 0) => [6u16, 0x1AF4, self.clase as u16 + 1, 1].iter().flat_map(|v| v.to_le_bytes()).collect(),
            (SEL_PROPIEDADES, 0) => match self.clase {
                Clase::Teclado => Vec::new(),
                // INPUT_PROP_POINTER.
                Clase::Raton | Clase::Tableta => vec![1],
            },
            (SEL_EVENTOS, tipo) => match (self.clase, u16::from(tipo)) {
                (Clase::Teclado, EV_KEY) => bits(&(1..=ULTIMA_TECLA).collect::<Vec<u16>>()),
                (Clase::Teclado, EV_LED) => bits(&[0, 1, 2]),
                (Clase::Teclado, EV_REP) => vec![0],
                (Clase::Raton, EV_KEY) => bits(&[BOTON_IZQUIERDO, BOTON_DERECHO, BOTON_MEDIO, BOTON_LADO, BOTON_EXTRA]),
                (Clase::Raton, EV_REL) => bits(&[REL_X, REL_Y, REL_RUEDA_HORIZONTAL, REL_RUEDA]),
                (Clase::Tableta, EV_KEY) => bits(&[BOTON_IZQUIERDO, BOTON_DERECHO, BOTON_MEDIO]),
                (Clase::Tableta, EV_REL) => bits(&[REL_RUEDA]),
                (Clase::Tableta, EV_ABS) => bits(&[ABS_X, ABS_Y]),
                _ => Vec::new(),
            },
            (SEL_EJE, eje) if self.clase == Clase::Tableta && u16::from(eje) <= ABS_Y => {
                [0, MAXIMO_ABSOLUTO, 0, 0, 0].iter().flat_map(|v: &u32| v.to_le_bytes()).collect()
            }
            _ => Vec::new(),
        }
    }

    fn entregar(&mut self, colas: &mut Colas<'_>) -> Result<(), Falla> {
        let memoria = colas.memoria;
        let Some(cola) = colas.cola(0) else { return Ok(()) };
        while let Some(grupo) = self.en_espera.front() {
            if grupo.len() > usize::from(cola.tamano()) {
                self.descartados += 1;
                self.en_espera.pop_front();
                continue;
            }
            let mut tomadas: Vec<Cadena> = Vec::new();
            while tomadas.len() < grupo.len() {
                match cola.sacar(memoria)? {
                    Some(c) if c.largo_escritura() >= 8 => tomadas.push(c),
                    Some(c) => {
                        return Err(Falla::nueva(alloc::format!("un búfer de eventos de {} bytes", c.largo_escritura())));
                    }
                    None => break,
                }
            }
            if tomadas.len() < grupo.len() {
                while let Some(c) = tomadas.pop() {
                    cola.devolver(c);
                }
                if cola.esperar_mas(memoria)? {
                    continue;
                }
                return Ok(());
            }
            for (cadena, e) in tomadas.into_iter().zip(grupo) {
                let mut b = [0u8; 8];
                b[0..2].copy_from_slice(&e.tipo.to_le_bytes());
                b[2..4].copy_from_slice(&e.codigo.to_le_bytes());
                b[4..8].copy_from_slice(&e.valor.to_le_bytes());
                cadena.escribir(memoria, 0, &b)?;
                cola.completar(memoria, cadena, 8)?;
            }
            self.en_espera.pop_front();
        }
        cola.silenciar(memoria, false)
    }
}

impl Transporte<Entrada> {
    /// Manda un grupo de eventos (se le agrega la sincronización). Sin
    /// conductor listo se descarta.
    pub fn eventos(&self, eventos: &[Evento]) {
        self.intervenir(|e, colas| {
            if !colas.activo() || e.en_espera.len() >= MAXIMO_EN_ESPERA {
                e.descartados += 1;
                return Ok(());
            }
            let mut grupo = eventos.to_vec();
            grupo.push(Evento { tipo: EV_SYN, codigo: 0, valor: 0 });
            e.en_espera.push_back(grupo);
            e.entregar(colas)
        });
    }

    /// Una tecla o un botón que se aprieta o se suelta.
    pub fn tecla(&self, codigo: u16, apretada: bool) {
        self.eventos(&[Evento { tipo: EV_KEY, codigo, valor: u32::from(apretada) }]);
    }

    /// Movimiento relativo del ratón.
    pub fn mover(&self, dx: i32, dy: i32) {
        self.eventos(&[
            Evento { tipo: EV_REL, codigo: REL_X, valor: dx as u32 },
            Evento { tipo: EV_REL, codigo: REL_Y, valor: dy as u32 },
        ]);
    }

    pub fn rueda(&self, pasos: i32) {
        self.eventos(&[Evento { tipo: EV_REL, codigo: REL_RUEDA, valor: pasos as u32 }]);
    }

    /// Posición de la tableta, de 0 a `MAXIMO_ABSOLUTO` en cada eje.
    pub fn posicion(&self, x: u32, y: u32) {
        self.eventos(&[
            Evento { tipo: EV_ABS, codigo: ABS_X, valor: x.min(MAXIMO_ABSOLUTO) },
            Evento { tipo: EV_ABS, codigo: ABS_Y, valor: y.min(MAXIMO_ABSOLUTO) },
        ]);
    }
}

impl Modelo for Entrada {
    fn tipo(&self) -> u16 {
        18
    }

    fn nombre(&self) -> &'static str {
        "virtio-input"
    }

    fn clase(&self) -> u32 {
        match self.clase {
            Clase::Teclado => 0x09_00_00,
            Clase::Raton => 0x09_02_00,
            Clase::Tableta => 0x09_80_00,
        }
    }

    fn caracteristicas(&self) -> u64 {
        0
    }

    fn numero_colas(&self) -> u16 {
        2
    }

    fn tamano_cola(&self, _cola: u16) -> u16 {
        64
    }

    fn configuracion(&self) -> Vec<u8> {
        let dato = self.dato();
        let mut c = vec![0u8; 136];
        c[0] = self.seleccion;
        c[1] = self.subseleccion;
        let n = dato.len().min(128);
        c[2] = n as u8;
        c[8..8 + n].copy_from_slice(&dato[..n]);
        c
    }

    fn escribir_configuracion(&mut self, desde: usize, datos: &[u8]) {
        for (k, &v) in datos.iter().enumerate() {
            match desde + k {
                0 => self.seleccion = v,
                1 => self.subseleccion = v,
                _ => {}
            }
        }
    }

    fn reiniciar(&mut self) {
        self.seleccion = 0;
        self.subseleccion = 0;
        self.en_espera.clear();
        self.luces = 0;
    }

    fn atender(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        if cola == 0 {
            return self.entregar(colas);
        }
        // Cola de estado: el invitado enciende y apaga las luces.
        colas.vaciar_cola(cola, |m, c| {
            let mut b = [0u8; 8];
            c.leer_exacto(m, 0, &mut b)?;
            let (tipo, codigo) = (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]));
            if tipo == EV_LED && codigo < 8 {
                if u32::from_le_bytes([b[4], b[5], b[6], b[7]]) != 0 {
                    self.luces |= 1 << codigo;
                } else {
                    self.luces &= !(1 << codigo);
                }
            }
            Ok(0)
        })
    }
}
