//! El motor de gráficos (GR), que hace el dibujo 2D y el cómputo: encenderlo,
//! contar lo que trae la placa, dejarlo en su estado inicial y poner a correr
//! los dos procesadores que cambian de contexto (FECS y GPCCS). Registros,
//! orden y valores: I-128.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Causa, Fallo, Firmware, espera};

use crate::bios::Bios;
use crate::bios::dcb::Dcb;
use crate::bios::guiones::{self, Senas, Soporte as _};
use crate::chip::{Chip, Familia};
use crate::mem::Vram;
use crate::motores::acr::{self, Acr};
use crate::motores::falcon::Falcon;
use crate::motores::mmu;
use crate::motores::nvfw::{self, Archivo, Escritura};
use crate::motores::tablas::{self, Lista, Tablas};
use crate::soporte::Soporte;

/// Bit del motor en `NV_PMC_ENABLE`.
const PMC_GRAFICOS: u32 = 1 << 12;
const PLAZO_US: u64 = 2_000_000;
/// Más de lo que tiene ningún chip de estas familias.
pub const GPC_MAX: usize = 8;
const PPC_MAX: usize = 3;
const TPC_MAX: u32 = 64;

/// Registros de un GPC, de una de sus PPC, de uno de sus TPC y de un ROP.
pub const fn gpc(g: usize, r: usize) -> usize {
    0x50_0000 + g * 0x8000 + r
}
pub const fn ppc(g: usize, p: usize, r: usize) -> usize {
    0x50_3000 + g * 0x8000 + p * 0x200 + r
}
pub const fn tpc(g: usize, t: usize, r: usize) -> usize {
    0x50_4000 + g * 0x8000 + t * 0x800 + r
}
const fn rop(u: usize, r: usize) -> usize {
    0x41_0000 + u * 0x400 + r
}

/// Lo que cambia de un chip a otro y no se puede leer de él.
#[derive(Clone, Copy, Debug)]
pub struct Ajustes {
    pub ppc: usize,
    /// TPC por GPC con que numera las máscaras (0: no se usan).
    pub tpc_por_gpc: u32,
    pub gpc: usize,
    pub profundidad: u32,
    pub fichas: u32,
    pub paginas: u32,
    pub atributos_max: u32,
    pub atributos: u32,
    pub alfa_max: u32,
    pub alfa: u32,
    /// Atributos por TPC cuando se interrumpe a medio dibujo (GP102+).
    pub interrumpible: u32,
}

impl Ajustes {
    fn de(chip: &Chip) -> Ajustes {
        let kepler = Ajustes {
            ppc: 1,
            tpc_por_gpc: 0,
            gpc: 0,
            profundidad: 0x180,
            fichas: 0x600,
            paginas: 0x8000,
            atributos_max: 0x324,
            atributos: 0x218,
            alfa_max: 0x7ff,
            alfa: 0x648,
            interrumpible: 0,
        };
        let pascal = Ajustes {
            ppc: 3,
            tpc_por_gpc: 5,
            gpc: 6,
            fichas: 0x900,
            paginas: 0x2_0000,
            atributos_max: 0x4b0,
            atributos: 0x320,
            alfa_max: 0xc00,
            alfa: 0x800,
            interrumpible: 0xba8,
            ..kepler
        };
        match chip.conjunto {
            0xf0 => Ajustes { ppc: 2, fichas: 0x7c0, ..kepler },
            0xf1 => Ajustes { ppc: 2, ..kepler },
            0x106 | 0x108 => Ajustes { profundidad: 0xc2, fichas: 0x200, ..kepler },
            0x117 | 0x118 => {
                Ajustes { ppc: 2, fichas: 0x2c0, atributos_max: 0xff0, atributos: 0xaa0, alfa_max: 0x1800, alfa: 0x1000, ..kepler }
            }
            0x120 | 0x124 | 0x126 => Ajustes {
                ppc: 2,
                tpc_por_gpc: 4,
                fichas: 0x780,
                paginas: 0x2_0000,
                atributos_max: 0x600,
                atributos: 0x400,
                alfa_max: 0x1800,
                alfa: 0x1000,
                ..kepler
            },
            0x130 => Ajustes { ppc: 2, fichas: 0x1080, atributos_max: 0x660, atributos: 0x440, interrumpible: 0, ..pascal },
            0x132 | 0x134 | 0x136 => pascal,
            0x137 | 0x138 => Ajustes {
                ppc: 1,
                tpc_por_gpc: 3,
                gpc: 2,
                fichas: 0x300,
                atributos_max: 0x15de,
                atributos: 0x540,
                interrumpible: 0xe94,
                ..pascal
            },
            0x140 => Ajustes {
                tpc_por_gpc: 7,
                fichas: 0x1680,
                atributos_max: 0x6c0,
                atributos: 0x480,
                interrumpible: 0xd10,
                ..pascal
            },
            _ => kepler,
        }
    }
}

/// Las unidades que la fábrica dejó encendidas en esta placa.
pub struct Topologia {
    pub gpc: usize,
    pub rops: usize,
    pub tpc: [u32; GPC_MAX],
    pub tpc_max: u32,
    pub tpc_total: u32,
    /// Qué TPC cuelgan de cada PPC.
    pub ppc: [[u32; PPC_MAX]; GPC_MAX],
    pub ppc_min: u32,
    pub ppc_max: u32,
    /// A qué GPC va cada cuadro de pantalla.
    pub cuadros: [u8; TPC_MAX as usize],
    pub salto: u32,
    /// El GPC y el TPC de cada procesador de sombreado.
    pub procesadores: Vec<(usize, usize)>,
}

impl Topologia {
    fn leer(regs: &Registros, chip: &Chip, a: &Ajustes) -> Result<Topologia, Fallo> {
        let v = regs.leer32(0x40_9604);
        let cuantos = (v & 0x1f) as usize;
        let rops = if chip.familia >= Familia::Maxwell2 { regs.leer32(0x12_006c) } else { v >> 16 & 0x1f };
        if cuantos == 0 || cuantos > GPC_MAX || rops > 64 {
            return Err(Fallo::protocolo(format!("el motor de gráficos dice tener {cuantos} GPC y {rops} ROP ({v:#010x})")));
        }
        let mut t = Topologia {
            gpc: cuantos,
            rops: rops as usize,
            tpc: [0; GPC_MAX],
            tpc_max: 0,
            tpc_total: 0,
            ppc: [[0; PPC_MAX]; GPC_MAX],
            ppc_min: 0,
            ppc_max: 0,
            cuadros: [0xff; TPC_MAX as usize],
            salto: 0,
            procesadores: Vec::new(),
        };
        for g in 0..cuantos {
            let n = regs.leer32(gpc(g, 0x2608));
            if n > 8 {
                return Err(Fallo::protocolo(format!("el GPC {g} dice tener {n:#x} TPC")));
            }
            t.tpc[g] = n;
            t.tpc_max = t.tpc_max.max(n);
            t.tpc_total += n;
            for p in 0..a.ppc.min(PPC_MAX) {
                let mascara = regs.leer32(gpc(g, 0x0c30 + p * 4)) & 0xff;
                t.ppc[g][p] = mascara;
                if mascara != 0 {
                    let n = mascara.count_ones();
                    t.ppc_min = if t.ppc_min == 0 { n } else { t.ppc_min.min(n) };
                    t.ppc_max = t.ppc_max.max(n);
                }
            }
        }
        let tope = if chip.familia == Familia::Volta { TPC_MAX } else { 31 };
        if t.tpc_total == 0 || t.tpc_total > tope || t.ppc_max == 0 {
            return Err(Fallo::protocolo(format!("el motor de gráficos dice tener {} TPC en {cuantos} GPC", t.tpc_total)));
        }
        t.repartir_cuadros(chip);
        t.procesadores = if chip.familia == Familia::Volta { t.procesadores_volta() } else { t.procesadores_en_fila() };
        Ok(t)
    }

    /// Los TPC de una PPC.
    pub fn por_ppc(&self, g: usize, p: usize) -> u32 {
        self.ppc[g][p].count_ones()
    }

    fn procesadores_en_fila(&self) -> Vec<(usize, usize)> {
        let mut lista = Vec::new();
        for t in 0..self.tpc_max {
            for g in 0..self.gpc {
                if t < self.tpc[g] {
                    lista.push((g, t as usize));
                }
            }
        }
        lista
    }

    /// En Volta se numeran quitando cada vez el TPC cuya falta menos
    /// desequilibra lo que queda.
    fn procesadores_volta(&self) -> Vec<(usize, usize)> {
        let mut quedan = [0u32; GPC_MAX];
        for g in 0..self.gpc {
            quedan[g] = self.ppc[g].iter().fold(0, |a, &m| a | m);
        }
        let mut lista = Vec::new();
        for _ in 0..self.tpc_total {
            let mut mejor: Option<(i64, usize, u32)> = None;
            for g in 0..self.gpc {
                for t in (0..self.tpc[g]).filter(|&t| quedan[g] & 1 << t != 0) {
                    let v = self.equilibrio(&quedan, g, t);
                    if mejor.is_none_or(|(m, ..)| v > m) {
                        mejor = Some((v, g, t));
                    }
                }
            }
            let Some((_, g, t)) = mejor else { break };
            quedan[g] &= !(1 << t);
            lista.push((g, t as usize));
        }
        lista
    }

    fn equilibrio(&self, quedan: &[u32; GPC_MAX], sin_gpc: usize, sin_tpc: u32) -> i64 {
        const ESCALA: i64 = 512;
        let (mut minimo, mut suma, mut maximo, mut ppcs, mut todas) = (ESCALA, 0i64, 0i64, 0i64, 0i64);
        let mut cuantos = [0i64; GPC_MAX];
        for g in 0..self.gpc {
            let quitar = if g == sin_gpc { 1 << sin_tpc } else { 0 };
            let mascara = quedan[g] & !quitar;
            cuantos[g] = i64::from(mascara.count_ones());
            suma += cuantos[g];
            maximo = maximo.max(cuantos[g]);
            minimo = minimo.min(ESCALA * cuantos[g] / i64::from(self.tpc[g].max(1)));
            for &m in self.ppc[g].iter().filter(|&&m| m != 0) {
                todas += 1;
                ppcs += i64::from(m & mascara != 0);
            }
        }
        if maximo == 0 {
            return 0;
        }
        let gpcs = self.gpc as i64;
        let media = ESCALA * suma / gpcs;
        let desvio = cuantos[..self.gpc].iter().fold(0, |a, &n| a + (media - ESCALA * n).abs()) / gpcs;
        1024 * 1024 * minimo + 1024 * (ESCALA * ppcs / todas.max(1)) + (ESCALA - desvio / maximo)
    }

    /// En Volta el TPC se numera sin contar de qué PPC cuelga.
    pub fn tpc_sin_ppc(&self, g: usize, t: usize) -> usize {
        let mut antes = 0;
        for &m in &self.ppc[g] {
            if m & 1 << t != 0 {
                return (antes + (m & ((1 << t) - 1)).count_ones()) as usize;
            }
            antes += m.count_ones();
        }
        t
    }

    fn repartir_cuadros(&mut self, chip: &Chip) {
        if chip.familia >= Familia::Maxwell2 {
            let fijo: Option<(&[u8], u32)> = match (self.gpc, self.tpc_total) {
                (2, 8) => Some((&[0, 1, 1, 0, 0, 1, 1, 0], 1)),
                (4, 16) => Some((&[0, 1, 2, 3, 2, 3, 0, 1, 3, 0, 1, 2, 1, 2, 3, 0], 4)),
                (6, 24) => Some((&[0, 1, 2, 3, 4, 5, 3, 4, 5, 0, 1, 2, 0, 1, 2, 3, 4, 5, 3, 4, 5, 0, 1, 2], 5)),
                _ => None,
            };
            if let Some((cuadros, salto)) = fijo {
                self.cuadros[..cuadros.len()].copy_from_slice(cuadros);
                self.salto = salto;
                return;
            }
        }
        self.salto = match self.tpc_total {
            15 | 10 => 6,
            14 => 5,
            13 | 3 => 2,
            11 => 7,
            7 | 5 | 2 | 1 => 1,
            n => [3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61].into_iter().find(|p| n % p != 0).unwrap_or(3),
        };
        // Los GPC de más a menos TPC, sin mover los iguales.
        let mut orden: Vec<usize> = (0..self.gpc).collect();
        orden.sort_by_key(|&g| core::cmp::Reverse(self.tpc[g]));
        let gpcs = self.gpc as i64;
        let maximo = i64::from(self.tpc_max);
        let factor = if gpcs * maximo & 1 != 0 { 2 } else { 1 };
        let comun = gpcs * maximo * factor;
        let fraccion: Vec<i64> = orden.iter().map(|&g| i64::from(self.tpc[g]) * gpcs * factor).collect();
        let mut error: Vec<i64> = fraccion.iter().enumerate().map(|(i, f)| f + i as i64 * maximo * factor - comun / 2).collect();
        let mut i = 0;
        // Cada vuelta reparte al menos un cuadro; el tope es por si acaso.
        for _ in 0..TPC_MAX * 4 {
            for j in 0..orden.len() {
                if error[j] * 2 >= comun {
                    if let Some(c) = self.cuadros.get_mut(i) {
                        *c = orden[j] as u8;
                    }
                    i += 1;
                    error[j] += fraccion[j] - comun;
                } else {
                    error[j] += fraccion[j];
                }
            }
            if i >= self.tpc_total as usize {
                break;
            }
        }
    }
}

/// Las listas de inicio: las propias hasta Maxwell 1 y las del firmware después.
pub enum Programas {
    Propios(&'static Tablas),
    Firmados { registros: Vec<Escritura>, contexto: Vec<Escritura>, ordenes: Vec<Escritura>, metodos: Vec<Escritura> },
}

pub struct Graficos {
    pub chip: Chip,
    pub ajustes: Ajustes,
    pub topologia: Topologia,
    pub programas: Programas,
    /// Número del motor en PFIFO.
    motor: u32,
    acr: Option<Acr>,
    /// Las dos páginas donde la MMU desvía lo que falla en modo de depuración.
    desvio: u64,
    /// Bytes de la imagen de un contexto.
    pub tamano: u32,
}

/// Lo que hace falta de la placa para encender el motor.
pub struct Placa<'a> {
    pub regs: &'a Registros,
    pub bios: &'a Bios,
    pub dcb: &'a Dcb,
}

fn tablas_de(conjunto: u16) -> Option<&'static Tablas> {
    Some(match conjunto {
        0xe4 | 0xe6 | 0xe7 => &tablas::GK104,
        0xf0 => &tablas::GK110,
        0xf1 => &tablas::GK110B,
        0x106 | 0x108 => &tablas::GK208,
        0x117 | 0x118 => &tablas::GM107,
        _ => return None,
    })
}

fn encender_bloque(regs: &Registros, si: bool) {
    regs.cambiar32(0x00_0200, PMC_GRAFICOS, if si { PMC_GRAFICOS } else { 0 });
    regs.asentar(0x00_0200);
}

/// Kepler apaga por su cuenta los GPC sin uso: aquí se dejan con corriente.
fn dar_corriente(regs: &Registros, conjunto: u16) -> Result<(), Fallo> {
    let pulso = |poner: u32, quitar: u32| {
        regs.cambiar32(0x10_a78c, quitar, poner);
        regs.cambiar32(0x10_a78c, 1, 1);
        regs.cambiar32(0x10_a78c, 1, 0);
    };
    let abrir = || {
        encender_bloque(regs, false);
        regs.cambiar32(0x00_0200, 0x0800_0000, 0x0800_0000);
        espera::pausa_ms(50);
        pulso(2, 2);
    };
    let cerrar = || {
        pulso(0, 2);
        regs.cambiar32(0x00_0200, 0x0800_0000, 0);
        encender_bloque(regs, true);
    };
    match conjunto {
        0xe4 | 0xe6 | 0xe7 => {
            // El fusible dice si la placa sabe cortarles la corriente.
            let (a, b) = (regs.leer32(0x02_2400), regs.leer32(0x02_1000));
            regs.escribir32(0x02_2400, a | 0x800);
            regs.escribir32(0x02_1000, b | 1);
            let fusible = regs.leer32(0x02_1100 + 0x31c);
            regs.escribir32(0x02_1000, b);
            regs.escribir32(0x02_2400, a);
            if fusible & 1 == 0 {
                return Ok(());
            }
            abrir();
            regs.cambiar32(0x02_0004, 0xc000_0000, 0x4000_0000);
            espera::pausa_ms(50);
            cerrar();
            let cuales: &[u32] = match conjunto {
                0xe4 => &[0x0400_0000, 0x0600_0000, 0x0c00_0000, 0x0e00_0000],
                0xe6 => &[0x0200_0000, 0x0400_0000, 0x0a00_0000],
                _ => &[0x0200_0000],
            };
            for &c in cuales {
                for (orden, veces) in [(0x8000_a41f | c, 6), (0x8000_0421 | c, 1)] {
                    regs.escribir32(0x00_c800, 0);
                    regs.escribir32(0x00_c808, 0);
                    regs.escribir32(0x00_c800, orden);
                    if espera::hasta(PLAZO_US, || regs.leer32(0x00_c800) & 0x4000_0000 != 0) {
                        for _ in 0..veces {
                            regs.escribir32(0x00_c804, 0);
                        }
                    }
                    regs.escribir32(0x00_c800, 0);
                }
            }
        }
        0xf0 | 0xf1 | 0x106 | 0x108 => {
            const PASOS: [(usize, u32); 16] = [
                (0x02_0520, 0xffff_fffc),
                (0x02_0524, 0xffff_fffe),
                (0x02_0524, 0xffff_fffc),
                (0x02_0524, 0xffff_fff8),
                (0x02_0524, 0xffff_ffe0),
                (0x02_0530, 0xffff_fffe),
                (0x02_052c, 0xffff_fffa),
                (0x02_052c, 0xffff_fff0),
                (0x02_052c, 0xffff_ffc0),
                (0x02_052c, 0xffff_ff00),
                (0x02_052c, 0xffff_fc00),
                (0x02_052c, 0xfffc_fc00),
                (0x02_052c, 0xfff0_fc00),
                (0x02_052c, 0xff80_fc00),
                (0x02_0528, 0xffff_fffe),
                (0x02_0528, 0xffff_fffc),
            ];
            abrir();
            for (r, v) in PASOS {
                regs.escribir32(r, v);
                if !espera::hasta(PLAZO_US, || regs.leer32(r) & 0x8000_0000 == 0) {
                    cerrar();
                    return Err(Fallo::plazo(&format!("los gráficos no toman corriente ({r:#x} = {:#010x})", regs.leer32(r))));
                }
            }
            cerrar();
        }
        _ => {}
    }
    Ok(())
}

impl Graficos {
    /// Enciende el motor, cuenta lo que trae y consigue su microcódigo. El motor
    /// queda en su estado inicial y con FECS y GPCCS corriendo.
    pub fn nuevo(placa: &Placa<'_>, chip: &Chip, motor: u32, vram: &mut Vram, fw: &Firmware) -> Result<Graficos, Fallo> {
        let regs = placa.regs;
        let ajustes = Ajustes::de(chip);
        let carpeta = nvfw::carpeta(chip.conjunto);
        let programas = match (tablas_de(chip.conjunto), carpeta) {
            (Some(t), _) => Programas::Propios(t),
            (None, Some(c)) => {
                let leer = |n: &str| Archivo::leer(fw, format!("{c}/gr/sw_{n}.bin"));
                Programas::Firmados {
                    registros: nvfw::pares(&leer("nonctx")?),
                    contexto: nvfw::ternas(&leer("ctx")?),
                    ordenes: nvfw::pares(&leer("bundle_init")?),
                    metodos: nvfw::pares(&leer("method_init")?),
                }
            }
            _ => return Err(Fallo::no_soportado(&format!("los motores de {}", chip.nombre()))),
        };
        Self::reiniciar_bloque(regs, chip)?;
        let topologia = Topologia::leer(regs, chip, &ajustes)?;
        let desvio = vram.reservar(0x2000, 0x1000)?;
        let mut g = Graficos { chip: *chip, ajustes, topologia, programas, motor, acr: None, desvio, tamano: 0 };
        let r = (|| -> Result<(), Fallo> {
            mmu::limpiar(vram, desvio, 0x2000)?;
            if let (Programas::Firmados { .. }, Some(c)) = (&g.programas, carpeta) {
                if chip.conjunto >= 0x132 {
                    acr::abrir_vpr(regs, fw, c).map_err(|f| f.en("abrir la memoria protegida"))?;
                }
                g.acr = Some(Acr::nuevo(regs, chip, vram, fw, c)?);
            }
            g.iniciar(placa, vram)
        })();
        if let Err(f) = r {
            g.soltar(regs, vram);
            return Err(f);
        }
        Ok(g)
    }

    fn reiniciar_bloque(regs: &Registros, chip: &Chip) -> Result<(), Fallo> {
        encender_bloque(regs, false);
        // GP107 y GP108 no arrancan bien si se los apaga menos tiempo.
        if matches!(chip.conjunto, 0x137 | 0x138) {
            espera::pausa_ms(50);
        } else {
            espera::pausa_us(20);
        }
        encender_bloque(regs, true);
        dar_corriente(regs, chip.conjunto)
    }

    /// Vuelve a dejarlo como recién encendido, tras un cuelgue o al reanudar.
    /// `todo`: también se perdió lo que el arranque seguro tenía en memoria.
    pub fn reiniciar(&mut self, placa: &Placa<'_>, vram: &Vram, todo: bool) -> Result<(), Fallo> {
        if todo && let Some(a) = self.acr.as_mut() {
            a.olvidar();
        }
        Self::reiniciar_bloque(placa.regs, &self.chip)?;
        self.iniciar(placa, vram)
    }

    /// Antes de quedarse sin corriente: devuelve la zona protegida.
    pub fn suspender(&mut self, regs: &Registros, vram: &Vram) -> Result<(), Fallo> {
        match self.acr.as_mut() {
            Some(a) => a.quitar(regs, vram),
            None => Ok(()),
        }
    }

    pub fn soltar(&mut self, regs: &Registros, vram: &mut Vram) {
        if let Some(mut a) = self.acr.take() {
            // Si no la devuelve, esa memoria sigue protegida: no se reparte.
            if a.quitar(regs, vram).is_ok() {
                a.soltar(vram);
            }
        }
        encender_bloque(regs, false);
        vram.liberar(self.desvio, 0x2000);
    }

    /// Su número en PFIFO.
    pub fn motor(&self) -> u32 {
        self.motor
    }

    pub fn firmado(&self) -> bool {
        matches!(self.programas, Programas::Firmados { .. })
    }

    /// Espera a que el motor no tenga nada en marcha.
    pub fn quieto(&self, regs: &Registros) -> Result<(), Fallo> {
        let ocupado = || {
            regs.leer32(0x40_0700);
            regs.leer32(0x00_0200) & PMC_GRAFICOS != 0
                && (regs.leer32(0x40_060c) & 1 != 0 || regs.leer32(0x00_2640 + self.motor as usize * 8) & 0x8000 != 0)
        };
        if !espera::hasta(PLAZO_US, || !ocupado()) {
            return Err(Fallo::plazo(&format!("el motor de gráficos no se queda quieto ({})", self.estado(regs))));
        }
        Ok(())
    }

    /// `NV_PMC` 0x260: congela los contadores mientras se carga (hasta Maxwell).
    pub fn congelar(&self, regs: &Registros, si: bool) {
        if self.chip.familia < Familia::Pascal {
            regs.escribir32(0x00_0260, u32::from(!si));
        }
    }

    fn iniciar(&mut self, placa: &Placa<'_>, vram: &Vram) -> Result<(), Fallo> {
        let regs = placa.regs;
        let f = self.chip.familia;
        let conjunto = self.chip.conjunto;
        let t = &self.topologia;
        let w = |r: usize, v: u32| regs.escribir32(r, v);
        let poner = |r: usize, v: u32| regs.cambiar32(r, v, v);
        self.memoria(regs);
        regs.cambiar32(0x40_0500, 0x0001_0001, 0);
        // La MMU de los GPC.
        let (escribe, lee) = ((self.desvio >> 8) as u32, ((self.desvio + 0x1000) >> 8) as u32);
        match f {
            Familia::Kepler => {
                w(0x41_8880, regs.leer32(0x10_0c80) & 1);
                w(0x41_88a4, 0x0300_0000);
                for r in [0x41_8888, 0x41_888c, 0x41_8890, 0x41_8894] {
                    w(r, 0);
                }
                w(0x41_88b4, escribe);
                w(0x41_88b8, lee);
            }
            Familia::Maxwell1 => {
                for r in [0x41_8880, 0x41_8890, 0x41_8894] {
                    w(r, 0);
                }
                w(0x41_88b4, escribe);
                w(0x41_88b8, lee);
            }
            _ => {
                w(0x41_8880, regs.leer32(0x10_0c80) & 0xf000_1fff);
                w(0x41_8890, 0);
                w(0x41_8894, 0);
                w(0x41_88b4, regs.leer32(0x10_0cc8));
                w(0x41_88b8, regs.leer32(0x10_0ccc));
                w(0x41_88b0, regs.leer32(0x10_0cc4));
            }
        }
        match &self.programas {
            Programas::Propios(t) => escribir_lista(regs, t.registros),
            Programas::Firmados { registros, .. } => escribir_pares(regs, registros),
        }
        self.quieto(regs)?;
        if matches!(f, Familia::Maxwell1 | Familia::Maxwell2) {
            ajustes_del_bios(regs, placa.bios);
        }
        w(gpc(0, 0x3018), 1);
        self.zcull(regs);
        w(0x41_88ac, regs.leer32(0x10_0800));
        if f >= Familia::Maxwell2 {
            w(0x41_833c, regs.leer32(0x10_0804));
        }
        let fbps = regs.leer32(if f >= Familia::Maxwell2 { 0x12_006c } else { 0x12_0074 }) & 0xf;
        regs.cambiar32(0x40_8850, 0xf, fbps);
        regs.cambiar32(0x40_8958, 0xf, fbps);
        if f == Familia::Maxwell1 {
            self.guion_del_bios(placa)?;
        }
        if conjunto >= 0x132 {
            let mascara = (0..t.gpc).fold(0u32, |a, g| a | (regs.leer32(gpc(g, 0x0c50)) & 0xf) << (g * 4));
            w(0x41_81d0, mascara);
        }
        w(0x40_0500, 0x0001_0001);
        w(0x40_0100, u32::MAX);
        w(0x40_013c, u32::MAX);
        w(0x40_0124, 2);
        // Qué errores avisa FECS.
        match conjunto {
            0xe4 | 0xe6 | 0xe7 => {
                w(0x40_9ffc, 0);
                w(0x40_9c14, 0x3e3e);
                w(0x40_9c24, 0x000f_0001);
            }
            _ if f >= Familia::Pascal => w(0x40_9c24, 0x000e_0002),
            _ => w(0x40_9c24, if self.firmado() { 0x000e_0000 } else { 0x000e_0001 }),
        }
        if f >= Familia::Maxwell2 {
            w(0x40_5848, 0xc000_0000);
            poner(0x40_584c, 1);
        }
        for r in [0x40_4000, 0x40_4600, 0x40_8030, 0x40_6018, 0x40_4490] {
            w(r, 0xc000_0000);
        }
        w(0x40_7020, 0x4000_0000);
        w(0x40_5840, 0xc000_0000);
        w(0x40_5844, 0x00ff_ffff);
        let volta = f == Familia::Volta;
        if !volta {
            poner(0x41_9cc0, 8);
            for g in 0..t.gpc {
                for u in 0..t.tpc[g] as usize {
                    w(tpc(g, u, 0x48c), 0xc000_0000);
                }
            }
        }
        match conjunto {
            0xe4 | 0xe6 | 0xe7 => poner(0x41_9eb4, 0x1000),
            0xf0 | 0xf1 => {
                for b in [0x1000, 0x2000, 0x4000, 0x8000] {
                    poner(0x41_9eb4, b);
                }
                for b in [0x1000, 0x2000, 0x4000, 0x8000] {
                    regs.cambiar32(0x41_9eb4, b, 0);
                }
            }
            0x130 => {
                poner(0x41_9c9c, 0x0001_0000);
                poner(0x41_9c9c, 0x0002_0000);
            }
            _ => {}
        }
        for g in 0..t.gpc {
            for (p, _) in t.ppc[g].iter().enumerate().filter(|(_, m)| **m != 0) {
                w(ppc(g, p, 0x038), 0xc000_0000);
            }
        }
        for g in 0..t.gpc {
            for r in [0x0420, 0x0900, 0x1028, 0x0824] {
                w(gpc(g, r), 0xc000_0000);
            }
            for u in 0..t.tpc[g] as usize {
                w(tpc(g, u, 0x508), u32::MAX);
                w(tpc(g, u, 0x50c), u32::MAX);
                if !volta {
                    w(tpc(g, u, 0x224), 0xc000_0000);
                }
                w(tpc(g, u, 0x084), 0xc000_0000);
                match f {
                    Familia::Kepler => {}
                    Familia::Volta => w(tpc(g, u, 0x430), 0x403f_0000),
                    _ => w(tpc(g, u, 0x430), 0xc000_0000),
                }
                if volta {
                    w(tpc(g, u, 0x610), 1);
                    w(tpc(g, u, 0x72c), 4);
                    w(tpc(g, u, 0x7ac), 4);
                } else {
                    let (a, b) = match f {
                        Familia::Kepler => (0x001f_fffe, 0x0f),
                        Familia::Pascal => (0x00df_fffe, 0x105),
                        _ => (0x00df_fffe, 0x05),
                    };
                    w(tpc(g, u, 0x644), a);
                    w(tpc(g, u, 0x64c), b);
                }
            }
            w(gpc(g, 0x2c90), u32::MAX);
            w(gpc(g, 0x2c94), u32::MAX);
        }
        for u in 0..t.rops {
            w(rop(u, 0x144), 0x4000_0000);
            w(rop(u, 0x070), 0x4000_0000);
            w(rop(u, 0x204), u32::MAX);
            w(rop(u, 0x208), u32::MAX);
        }
        for r in [0x40_0108, 0x40_0138, 0x40_0118, 0x40_0130, 0x40_011c, 0x40_0134] {
            w(r, u32::MAX);
        }
        match f {
            Familia::Kepler => w(0x40_0054, 0x34ce_3464),
            Familia::Maxwell1 | Familia::Maxwell2 => w(0x40_0054, 0x2c35_0f63),
            _ => {}
        }
        if volta {
            poner(0x41_88a4, 0x0300_0000);
        }
        self.tamano = match self.programas {
            Programas::Propios(t) => self.arrancar_propios(regs, t)?,
            Programas::Firmados { .. } => self.arrancar_firmados(regs, vram)?,
        };
        if self.tamano == 0 || self.tamano > 16 << 20 {
            return Err(Fallo::protocolo(format!("FECS dice que un contexto mide {:#x} bytes", self.tamano)));
        }
        Ok(())
    }

    /// Lo que el motor necesita de la memoria de vídeo: las páginas de desvío y
    /// el tamaño de página de la caché.
    fn memoria(&self, regs: &Registros) {
        regs.escribir32(0x10_0cc8, (self.desvio >> 8) as u32);
        regs.escribir32(0x10_0ccc, ((self.desvio + 0x1000) >> 8) as u32);
        if self.chip.familia >= Familia::Maxwell2 {
            regs.cambiar32(0x10_0cc4, 0x0006_0000, 0);
        }
        let grandes = if regs.leer32(0x10_0c80) & 1 == 0 { 2 } else { 0 };
        let partes = regs.leer32(0x02_2438).min(16);
        let vivas = |apagadas: u32| (0..partes).filter(|p| apagadas & 1 << p == 0).count() as u32;
        match self.chip.familia {
            Familia::Kepler => {
                let n = vivas(regs.leer32(0x02_2554));
                regs.escribir32(0x17_e8d8, n);
                regs.escribir32(0x17_e000, n);
                regs.cambiar32(0x17_e8c0, 2, grandes);
            }
            Familia::Maxwell1 => {
                regs.escribir32(0x17_e27c, vivas(regs.leer32(0x02_1c14)));
                regs.cambiar32(0x17_e264, 2, grandes);
            }
            Familia::Maxwell2 => {}
            Familia::Pascal | Familia::Volta => {
                if self.chip.familia == Familia::Pascal {
                    regs.cambiar32(0x10_0c14, 0x0004_0000, 0);
                }
                if matches!(self.chip.conjunto, 0x130 | 0x140) {
                    // El concentrador de los motores de copia tiene su copia.
                    for (a, d) in [(0x1f_ac80, 0x10_0c80), (0x1f_acc4, 0x10_0cc4), (0x1f_acc8, 0x10_0cc8), (0x1f_accc, 0x10_0ccc)] {
                        if a + 4 <= regs.largo() {
                            regs.escribir32(a, regs.leer32(d));
                        }
                    }
                }
            }
        }
    }

    fn zcull(&self, regs: &Registros) {
        let t = &self.topologia;
        let reciproco = 0x0080_0000u32.div_ceil(t.tpc_total);
        let mut banco = [0u32; GPC_MAX];
        for i in (0..t.tpc_total.next_multiple_of(32) as usize).step_by(8) {
            let mut v = 0;
            for j in (0..8).filter(|j| i + j < t.tpc_total as usize) {
                if let Some(b) = t.cuadros.get(i + j).and_then(|&c| banco.get_mut(usize::from(c))) {
                    v |= (*b & 0xf) << (j * 4);
                    *b += 1;
                }
            }
            regs.escribir32(0x41_8980 + i / 2, v);
        }
        for g in 0..t.gpc {
            regs.escribir32(gpc(g, 0x0914), t.salto << 8 | t.tpc[g]);
            regs.escribir32(gpc(g, 0x0910), 0x0004_0000 | t.tpc_total);
            regs.escribir32(gpc(g, 0x0918), reciproco);
        }
        regs.escribir32(0x41_bfd4, reciproco);
    }

    /// GM107: el VBIOS trae un guion propio del motor de gráficos.
    fn guion_del_bios(&self, placa: &Placa<'_>) -> Result<(), Fallo> {
        let bios = placa.bios;
        let Some(p) = bios.bit(b'P').filter(|p| p.version == 2 && p.largo >= 0x2c) else { return Ok(()) };
        let d = bios.r32(p.datos + 0x28) as usize;
        if d == 0 || bios.r8(d) != 0x20 || bios.r8(d.saturating_add(1)) < 8 {
            return Ok(());
        }
        let donde = bios.r32(d.saturating_add(4));
        let Ok(donde) = u16::try_from(donde) else {
            return Err(Fallo::no_soportado(&format!("un guion de gráficos del VBIOS en {donde:#x}")));
        };
        let mut avisos = Vec::new();
        let mut s = Soporte { regs: placa.regs, chip: &self.chip, bios, dcb: placa.dcb, avisos: &mut avisos };
        let antes = s.leer(0x61_9444);
        let r = guiones::correr(&mut s, bios, placa.dcb, donde, Senas::default());
        s.escribir(0x61_9444, antes);
        r.map_err(|f| f.en("guion de gráficos del VBIOS"))
    }

    fn arrancar_propios(&self, regs: &Registros, t: &Tablas) -> Result<u32, Fallo> {
        let (fecs, gpccs) = (Falcon::de_graficos("FECS", 0x40_9000), Falcon::de_graficos("GPCCS", 0x41_a000));
        self.congelar(regs, true);
        for (f, codigo, datos) in [(&fecs, t.fecs_codigo, t.fecs_datos), (&gpccs, t.gpccs_codigo, t.gpccs_datos)] {
            f.poner_datos(regs, 0, &bytes(datos));
            let codigo = bytes(codigo);
            f.poner_codigo(regs, 0, &codigo, false);
            f.completar_codigo(regs, codigo.len());
        }
        self.congelar(regs, false);
        // A cada uno, qué registros guarda y repone al cambiar de contexto.
        guardados(regs, t.centro, 0x40_9000, 0, 0);
        guardados(regs, t.gpc_0, 0x41_a000, 0, 0x41_8000);
        guardados(regs, t.gpc_1, 0x41_a000, 0, 0x41_8000);
        guardados(regs, t.tpc, 0x41_a000, 4, 0x41_9800);
        guardados(regs, t.ppc, 0x41_a000, 8, 0x41_be00);
        fecs.escribir(regs, 0x10c, 0);
        fecs.escribir(regs, 0x100, 2);
        if !espera::hasta(PLAZO_US, || regs.leer32(0x40_9800) & 0x8000_0000 != 0) {
            return Err(Fallo::plazo(&format!("FECS no arranca ({}; {})", fecs.estado(regs), gpccs.estado(regs))));
        }
        Ok(regs.leer32(0x40_9804))
    }

    fn arrancar_firmados(&mut self, regs: &Registros, vram: &Vram) -> Result<u32, Fallo> {
        self.congelar(regs, true);
        let acr = self.acr.as_mut().ok_or_else(|| Fallo::protocolo("no se preparó el arranque seguro"))?;
        acr.arrancar_graficos(regs, vram).map_err(|f| f.en("arranque seguro de FECS y GPCCS"))?;
        self.congelar(regs, false);
        let (fecs, gpccs) = (Falcon::de_graficos("FECS", 0x40_9000), Falcon::de_graficos("GPCCS", 0x41_a000));
        regs.escribir32(0x40_9800, 0);
        regs.escribir32(0x41_a10c, 0);
        regs.escribir32(0x40_910c, 0);
        gpccs.arrancar(regs);
        fecs.arrancar(regs);
        if !espera::hasta(PLAZO_US, || regs.leer32(0x40_9800) & 1 != 0) {
            return Err(Fallo::plazo(&format!("FECS firmado no arranca ({}; {})", fecs.estado(regs), gpccs.estado(regs))));
        }
        // Su plazo para un cambio de contexto: el más largo.
        regs.escribir32(0x40_9800, 0);
        regs.escribir32(0x40_9500, 0x7fff_ffff);
        regs.escribir32(0x40_9504, 0x21);
        // Cuánto miden la imagen, la de zcull y la de los contadores: FECS
        // espera las tres preguntas.
        let mut tamano = 0;
        for (orden, que) in [(0x10, "la imagen"), (0x16, "la imagen de zcull"), (0x25, "la imagen de contadores")] {
            regs.escribir32(0x40_9800, 0);
            regs.escribir32(0x40_9500, 0);
            regs.escribir32(0x40_9504, orden);
            if !espera::hasta(PLAZO_US, || regs.leer32(0x40_9800) != 0) {
                return Err(Fallo::plazo(&format!("FECS no dice cuánto mide {que} ({})", fecs.estado(regs))));
            }
            if orden == 0x10 {
                tamano = regs.leer32(0x40_9800);
            }
        }
        Ok(tamano)
    }

    /// Una orden a FECS (firmado) que contesta `bien` o `mal` en su buzón.
    fn pedir(&self, regs: &Registros, orden: u32, dato: u32, bien: u32, mal: u32, que: &str) -> Result<(), Fallo> {
        regs.cambiar32(0x40_9800, bien | mal, 0);
        regs.escribir32(0x40_9500, dato);
        regs.escribir32(0x40_9504, orden);
        espera::hasta(PLAZO_US, || regs.leer32(0x40_9800) & (bien | mal) != 0);
        let v = regs.leer32(0x40_9800);
        if v & mal != 0 || v & bien == 0 {
            return Err(Fallo::nuevo(
                if v & mal != 0 { Causa::Rechazado } else { Causa::PlazoVencido },
                format!("FECS no pudo {que} (buzón {v:#010x}; {})", self.estado(regs)),
            ));
        }
        Ok(())
    }

    /// Pone a FECS en el contexto cuyo bloque de instancia es `inst`.
    pub fn tomar_contexto(&self, regs: &Registros, inst: u64) -> Result<(), Fallo> {
        let dato = 0x8000_0000 | (inst >> 12) as u32;
        if self.firmado() {
            return self.pedir(regs, 0x03, dato, 0x10, 0x20, "tomar un contexto");
        }
        regs.escribir32(0x40_9840, 0x8000_0000);
        regs.escribir32(0x40_9500, dato);
        regs.escribir32(0x40_9504, 1);
        if !espera::hasta(PLAZO_US, || regs.leer32(0x40_9800) & 0x8000_0000 != 0) {
            return Err(Fallo::plazo(&format!("FECS no toma un contexto ({})", self.estado(regs))));
        }
        Ok(())
    }

    /// Guarda en la memoria del contexto lo que haya ahora en el motor.
    pub fn guardar_contexto(&self, regs: &Registros, inst: u64) -> Result<(), Fallo> {
        if self.firmado() {
            self.pedir(regs, 0x09, 0x8000_0000 | (inst >> 12) as u32, 1, 2, "guardar el contexto inicial")?;
            regs.cambiar32(0x40_9b00, 0x8000_0000, 0);
            return Ok(());
        }
        regs.cambiar32(0x40_9b04, 0x8000_0000, 0);
        regs.escribir32(0x40_9000, 0x100);
        if !espera::hasta(PLAZO_US, || regs.leer32(0x40_9b00) & 0x8000_0000 == 0) {
            return Err(Fallo::plazo(&format!("FECS no guarda el contexto inicial ({})", self.estado(regs))));
        }
        Ok(())
    }

    /// Si el motor avisa de un error (método ilegal, trampa…).
    pub fn con_error(&self, regs: &Registros) -> bool {
        regs.leer32(0x40_0100) & 0x0038_0070 != 0
    }

    /// Qué dice el motor de sí mismo y de su último error.
    pub fn estado(&self, regs: &Registros) -> String {
        let l = |r: usize| regs.leer32(r);
        let mut texto = format!(
            "gráficos: avisos {:#010x}, trampas {:#010x}, ocupado {:#010x}/{:#010x}, canal {:#010x}, último método {:#010x} dato {:#010x}, FECS {:#010x}/{:#010x}",
            l(0x40_0100),
            l(0x40_0108),
            l(0x40_0700),
            l(0x40_060c),
            l(0x40_9b00),
            l(0x40_0704),
            l(0x40_0708),
            l(0x40_9800),
            l(0x40_9c18)
        );
        for (bit, nombre) in [
            (0x10, "método ilegal"),
            (0x20, "clase ilegal"),
            (0x40, "clase equivocada"),
            (0x0008_0000, "cambio de contexto"),
            (0x0010_0000, "dato ilegal"),
            (0x0020_0000, "trampa"),
        ] {
            if l(0x40_0100) & bit != 0 {
                texto.push_str(&format!(", {nombre}"));
            }
        }
        if l(0x40_0100) & 0x0010_0000 != 0 {
            texto.push_str(&format!(" (código {:#x})", l(0x40_0110)));
        }
        let trampas = l(0x40_0108);
        for (bit, nombre, r) in [
            (0x01, "DISPATCH", 0x40_4000),
            (0x02, "M2MF", 0x40_4600),
            (0x08, "CCACHE", 0x40_8030),
            (0x10, "SHADER", 0x40_5840),
            (0x40, "UNK6", 0x40_601c),
            (0x80, "MACRO", 0x40_4490),
            (0x100, "SKED", 0x40_7020),
        ] {
            if trampas & bit != 0 {
                texto.push_str(&format!(", {nombre} {:#010x}", l(r)));
            }
        }
        if trampas & 0x0100_0000 != 0 {
            let cuales = l(0x40_0118);
            for g in (0..self.topologia.gpc).filter(|g| cuales & 1 << g != 0) {
                texto.push_str(&format!(", GPC {g} {:#010x}", l(gpc(g, 0x2c90))));
                for t in 0..self.topologia.tpc[g] as usize {
                    let e = l(tpc(g, t, 0x508));
                    if e == 0 {
                        continue;
                    }
                    texto.push_str(&format!(", TPC {t} {e:#010x}"));
                    if self.chip.familia == Familia::Volta {
                        for s in [0, 0x80] {
                            texto.push_str(&format!(" sombreador {:#010x}/{:#010x}", l(tpc(g, t, 0x730 + s)), l(tpc(g, t, 0x734 + s))));
                        }
                    } else {
                        texto.push_str(&format!(" sombreador {:#010x}/{:#010x}", l(tpc(g, t, 0x648)), l(tpc(g, t, 0x650))));
                    }
                }
            }
        }
        texto
    }

    pub fn describir(&self, regs: &Registros) -> String {
        let t = &self.topologia;
        let mut texto = format!(
            "{} GPC, {} TPC, {} ROP, contexto de {} KiB, {}",
            t.gpc,
            t.tpc_total,
            t.rops,
            self.tamano >> 10,
            if self.firmado() { "microcódigo firmado" } else { "microcódigo propio" }
        );
        if let Some(a) = &self.acr {
            texto.push_str("; ");
            texto.push_str(&a.describir(regs));
        }
        texto
    }
}

/// Ajustes de los TPC que el VBIOS de Maxwell trae en su tabla P0260.
fn ajustes_del_bios(regs: &Registros, bios: &Bios) {
    const DONDE: [(usize, usize); 5] =
        [(0x41_9ed8, 0x41_9ee0), (0x41_9ad0, 0x41_9ad4), (0x41_9ae0, 0x41_9ae4), (0x41_9af0, 0x41_9af4), (0x41_9af8, 0x41_9afc)];
    let Some(p) = bios.bit(b'P').filter(|p| p.version == 2 && p.largo > 0x63) else { return };
    let d = bios.r32(p.datos + 0x60) as usize;
    if d == 0 || bios.r8(d) != 0x10 {
        return;
    }
    let (cabecera, cuantas, datos) =
        (usize::from(bios.r8(d.saturating_add(1))), usize::from(bios.r8(d.saturating_add(2))), usize::from(bios.r8(d.saturating_add(3))));
    let inicio = d.saturating_add(cabecera);
    for (i, &(control, dato)) in DONDE.iter().enumerate().take(cuantas) {
        regs.escribir32(control, bios.r32(inicio.saturating_add(i * 4)));
        for x in 0..datos {
            regs.escribir32(dato, bios.r32(inicio.saturating_add(cuantas * 4 + x * 4)));
        }
    }
}

fn bytes(palabras: &[u32]) -> Vec<u8> {
    palabras.iter().flat_map(|p| p.to_le_bytes()).collect()
}

/// Cada escritura de una lista, una por una.
pub fn filas(lista: Lista) -> impl Iterator<Item = Escritura> {
    lista.iter().flat_map(|parte| parte.iter()).flat_map(|&(d, n, paso, v)| (0..n).map(move |i| (d + i * paso, v)))
}

pub fn escribir_lista(regs: &Registros, lista: Lista) {
    for (r, v) in filas(lista) {
        regs.escribir32(r as usize, v);
    }
}

/// Lo mismo con una del firmware, que podría nombrar un registro que no existe.
pub fn escribir_pares(regs: &Registros, lista: &[Escritura]) {
    for &(r, v) in lista {
        let r = r as usize;
        if r % 4 == 0 && r.saturating_add(4) <= regs.largo() {
            regs.escribir32(r, v);
        }
    }
}

/// Anota en la memoria de FECS o GPCCS los registros de `lista` que guardan, en
/// tramos seguidos de hasta 32.
fn guardados(regs: &Registros, lista: Lista, falcon: usize, cual: u32, base: u32) {
    let (orden, dato) = (falcon + 0x1c0, falcon + 0x1c4);
    regs.escribir32(orden, 0x0200_0000 + cual);
    let a = regs.leer32(dato);
    let b = regs.leer32(dato);
    let mut fin = a.max(b);
    regs.escribir32(orden, 0x0100_0000 + fin);
    let mut tramo: Option<(u32, u32)> = None;
    for (r, _) in filas(lista) {
        let r = r.wrapping_sub(base);
        tramo = match tramo {
            Some((inicio, n)) if r == inicio + n * 4 && n < 32 => Some((inicio, n + 1)),
            anterior => {
                if let Some((inicio, n)) = anterior {
                    regs.escribir32(dato, (n - 1) << 26 | inicio);
                    fin = fin.wrapping_add(4);
                }
                Some((r, 1))
            }
        };
    }
    if let Some((inicio, n)) = tramo {
        regs.escribir32(dato, (n - 1) << 26 | inicio);
    }
    regs.escribir32(orden, 0x0100_0004 + cual);
    regs.escribir32(dato, fin.wrapping_add(4));
}
