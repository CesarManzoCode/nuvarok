//! Rellenos y copias por un motor de copia (CE): su canal en PFIFO, las pocas
//! páginas que el canal mapea y las órdenes. Los datos van con direcciones
//! físicas (VRAM o memoria del sistema fijada), así que las tablas de páginas
//! solo cubren el anillo, las órdenes y el semáforo. Registros, formatos y
//! métodos: I-091.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Memoria;
use controlador::pci::mmio::Registros;
use controlador::{Fallo, espera};

use crate::chip::{Chip, Familia};
use crate::mem::{self, Vram};

/// El canal del módulo en PFIFO.
const CANAL: u32 = 0;
/// El subcanal donde va el objeto de copia (convención de la clase).
const SUBCANAL: u32 = 4;

/// Desplazamientos dentro del bloque de VRAM del canal.
const INSTANCIA: u64 = 0x0_0000;
const LISTA: u64 = 0x0_2000;
const SEMAFORO: u64 = 0x0_3000;
const GPFIFO: u64 = 0x0_4000;
const EMPUJE: u64 = 0x0_8000;
const PAGINAS: u64 = 0x1_0000;
/// Donde los canales dejan hasta dónde mandaron: `POR_CANAL` bytes para cada
/// uno, también para los del motor de gráficos.
const USERD: u64 = 0x6_0000;
pub const POR_CANAL: u64 = 0x200;
/// Canales que caben.
pub const CANALES: u32 = 64;
/// Lo que ocupa el bloque entero.
const BLOQUE: u64 = USERD + POR_CANAL * CANALES as u64;
/// Dirección virtual donde el canal ve el bloque.
const VIRTUAL: u64 = 0x10_0000;

/// Entradas del anillo de envíos (8 bytes cada una).
const ENTRADAS: u32 = 512;
/// Cada envío usa un trozo fijo del búfer de órdenes.
const TROZOS: u64 = 128;
const PALABRAS_TROZO: u64 = 64;
/// Plazo de un envío.
const PLAZO_US: u64 = 2_000_000;

/// Un extremo de una transferencia.
#[derive(Clone, Copy, Debug)]
pub struct Extremo {
    pub direccion: u64,
    pub paso: u32,
    /// Memoria del sistema (dirección de bus) en vez de VRAM.
    pub sistema: bool,
}

/// Un rectángulo que se copia o se rellena.
#[derive(Clone, Copy, Debug)]
pub struct Rectangulo {
    pub destino: Extremo,
    /// `None`: rellenar con `color`.
    pub origen: Option<Extremo>,
    pub color: u32,
    /// Bytes de cada píxel (2 o 4).
    pub bytes: u32,
    /// En píxeles y líneas.
    pub ancho: u32,
    pub alto: u32,
}

/// Un canal en una lista de PFIFO.
#[derive(Clone, Copy, Debug)]
pub struct Miembro {
    pub canal: u32,
    /// Su bloque de instancia y su USERD.
    pub instancia: u64,
    pub userd: u64,
}

impl Miembro {
    /// Su entrada en la lista, y cuántas palabras ocupa.
    fn entrada(&self, familia: Familia) -> ([u32; 4], usize) {
        match familia {
            Familia::Kepler => ([self.canal, 0, 0, 0], 2),
            Familia::Volta => (
                [self.userd as u32, (self.userd >> 32) as u32, self.instancia as u32 | self.canal, (self.instancia >> 32) as u32],
                4,
            ),
            _ => ([self.canal, (self.instancia >> 12) as u32, 0, 0], 2),
        }
    }
}

/// Escribe en `donde` una lista con esos canales y hace que PFIFO la tome. Con
/// `grupos`, cada canal va en un grupo propio con su mismo número, que es lo que
/// pide el motor de gráficos desde Pascal.
pub fn poner_lista(regs: &Registros, familia: Familia, donde: u64, lista: u32, canales: &[Miembro], grupos: bool) -> Result<(), Fallo> {
    let mut d = donde;
    let mut cuantas = 0;
    let mut poner = |e: [u32; 4], n: usize| {
        for v in &e[..n] {
            mem::escribir32(regs, d, *v);
            d += 4;
        }
        cuantas += 1;
    };
    for m in canales {
        if grupos {
            if familia == Familia::Volta {
                poner([128 << 24 | 3 << 16 | 1, 1, m.canal, 0], 4);
            } else {
                poner([1 << 26 | 128 << 18 | 3 << 14 | 0x2000 | m.canal, 0, 0, 0], 2);
            }
        }
        let (e, n) = m.entrada(familia);
        poner(e, n);
    }
    mem::asentar(regs)?;
    // La lista no queda bloqueada.
    regs.cambiar32(0x00_2630, 1 << lista, 0);
    regs.escribir32(0x00_2270, (donde >> 12) as u32);
    regs.escribir32(0x00_2274, lista << 20 | cuantas);
    espera::bits("PFIFO no toma la lista de canales", PLAZO_US, 0x0010_0000, 0, || regs.leer32(0x00_2284 + lista as usize * 8))?;
    Ok(())
}

/// El motor de copia que se eligió de la tabla del chip.
#[derive(Clone, Copy, Debug)]
struct Motor {
    lista: u32,
    /// Bit en `NV_PMC_ENABLE`.
    reinicio: Option<u32>,
    /// Comparte la lista de gráficos (sin contexto de gráficos no anda).
    con_graficos: bool,
}

/// Lee la tabla de motores del chip (`NV_PTOP_DEVICE_INFO`) y elige un CE.
fn elegir(regs: &Registros) -> Result<Motor, Fallo> {
    let mut tipo = u32::MAX;
    let (mut lista, mut reinicio) = (None, None);
    let mut graficos = None;
    let mut copias: Vec<(u32, Option<u32>)> = Vec::new();
    for i in 0..64usize {
        let d = regs.leer32(0x02_2700 + i * 4);
        match d & 3 {
            0 => continue,
            2 => {
                if d & 0x10 != 0 {
                    lista = Some((d & 0x01e0_0000) >> 21);
                }
                if d & 0x04 != 0 {
                    reinicio = Some((d & 0x0000_3e00) >> 9);
                }
            }
            3 => tipo = (d & 0x7fff_fffc) >> 2,
            _ => {}
        }
        if d & 0x8000_0000 != 0 {
            continue;
        }
        if let Some(l) = lista {
            match tipo {
                0 => graficos = Some(l),
                // Los CE de Kepler y Maxwell, y el genérico desde Pascal.
                1..=3 | 0x13 => copias.push((l, reinicio)),
                _ => {}
            }
        }
        (tipo, lista, reinicio) = (u32::MAX, None, None);
    }
    let propio = copias.iter().find(|(l, _)| Some(*l) != graficos);
    let (&(lista, reinicio), con_graficos) = match propio {
        Some(c) => (c, false),
        None => (copias.first().ok_or_else(|| Fallo::protocolo("la tabla del chip no tiene ningún motor de copia"))?, true),
    };
    Ok(Motor { lista, reinicio, con_graficos })
}

/// La clase de copia de cada generación.
pub fn clase(chip: &Chip) -> u32 {
    match chip.familia {
        Familia::Kepler | Familia::Maxwell1 => 0xa0b5,
        Familia::Maxwell2 => 0xb0b5,
        Familia::Pascal if chip.conjunto == 0x130 => 0xc0b5,
        Familia::Pascal => 0xc1b5,
        Familia::Volta => 0xc3b5,
    }
}

pub struct Copias {
    motor: Motor,
    clase: u32,
    familia: Familia,
    /// El bloque del canal en la VRAM.
    bloque: u64,
    encendido: bool,
    /// PFIFO ya se reinició y está en marcha.
    pfifo: bool,
    /// El motor de gráficos también usa PFIFO: ya no se puede reiniciar entero.
    compartido: bool,
    /// Los canales de gráficos, cuando este motor está en su misma lista.
    pub vecinos: Vec<Miembro>,
    /// Próxima entrada del anillo.
    puesto: u32,
    /// Vallas: la última mandada, la última cumplida y el tramo
    /// (`desde`, `perdida`] que se perdió en la última recuperación.
    mandada: u64,
    cumplida: u64,
    desde: u64,
    perdida: u64,
}

impl Copias {
    /// Elige el motor y reserva su memoria; el hardware no se toca todavía.
    pub fn nuevas(regs: &Registros, chip: &Chip, vram: &mut Vram) -> Result<Copias, Fallo> {
        let motor = elegir(regs)?;
        let bloque = vram.reservar(BLOQUE, 0x1_0000)?;
        Ok(Copias {
            motor,
            clase: clase(chip),
            familia: chip.familia,
            bloque,
            encendido: false,
            pfifo: false,
            compartido: false,
            vecinos: Vec::new(),
            puesto: 0,
            mandada: 0,
            cumplida: 0,
            desde: 0,
            perdida: 0,
        })
    }

    pub fn describir(&self, regs: &Registros) -> String {
        format!(
            "copias: clase {:#06x}, lista {}{}, {}; vallas mandada {} cumplida {} perdida {}{}",
            self.clase,
            self.motor.lista,
            if self.motor.con_graficos { " (compartida con gráficos)" } else { "" },
            if self.encendido { "encendido" } else { "apagado" },
            self.mandada,
            self.cumplida,
            self.perdida,
            if self.encendido { format!("; canal {:#010x}", regs.leer32(0x80_0004 + CANAL as usize * 8)) } else { String::new() }
        )
    }

    /// Pone PFIFO en marcha para que lo use también el motor de gráficos, y da
    /// dónde van los USERD de los canales.
    pub fn compartir(&mut self, regs: &Registros) -> Result<u64, Fallo> {
        if !self.pfifo {
            self.encender_pfifo(regs)?;
        }
        self.compartido = true;
        Ok(self.bloque + USERD)
    }

    /// Todo lo de PFIFO se va a perder: al dormir o al reiniciar la gráfica.
    pub fn apagar(&mut self, regs: &Registros) {
        self.perder(regs);
        self.pfifo = false;
        self.compartido = false;
        self.vecinos.clear();
    }

    /// Su canal, si está en marcha en esa lista.
    pub fn miembro_en(&self, lista: u32) -> Option<Miembro> {
        (self.encendido && self.motor.lista == lista).then(|| self.miembro())
    }

    /// La lista donde está este motor.
    pub fn lista(&self) -> u32 {
        self.motor.lista
    }

    fn miembro(&self) -> Miembro {
        Miembro { canal: CANAL, instancia: self.bloque + INSTANCIA, userd: self.userd() }
    }

    fn userd(&self) -> u64 {
        self.bloque + USERD + u64::from(CANAL) * POR_CANAL
    }

    /// Reinicia PFIFO y el motor de copia.
    fn encender_pfifo(&mut self, regs: &Registros) -> Result<(), Fallo> {
        // PFIFO es el bit 8 de `NV_PMC_ENABLE`.
        let motores = 0x100 | self.motor.reinicio.map_or(0, |b| 1u32 << b);
        regs.cambiar32(0x00_0200, motores, 0);
        regs.asentar(0x00_0200);
        regs.cambiar32(0x00_0200, motores, motores);
        regs.asentar(0x00_0200);
        // Los PBDMA: cuántos hay se sabe por los bits que aceptan.
        let antes = regs.leer32(0x00_0204);
        regs.escribir32(0x00_0204, u32::MAX);
        let pbdmas = regs.leer32(0x00_0204).count_ones().min(32);
        let todos = u32::MAX.checked_shr(32 - pbdmas).unwrap_or(0);
        regs.escribir32(0x00_0204, todos.max(antes));
        regs.cambiar32(0x00_2a04, 0xbfff_ffff, 0xbfff_ffff);
        for p in 0..pbdmas as usize {
            let base = 0x04_0000 + p * 0x2000;
            regs.cambiar32(base + 0x13c, 0x1000_0100, 0);
            regs.escribir32(base + 0x108, u32::MAX);
            // Sin interrupciones: el módulo sondea.
            regs.escribir32(base + 0x10c, 0);
            regs.escribir32(base + 0x148, u32::MAX);
            regs.escribir32(base + 0x14c, 0);
            if self.familia >= Familia::Maxwell1 {
                regs.escribir32(base + 0x12c, 0x000f_4240);
            }
        }
        regs.escribir32(0x00_2100, u32::MAX);
        regs.escribir32(0x00_2140, 0);
        mem::rellenar(regs, self.bloque + USERD, BLOQUE - USERD, 0);
        mem::asentar(regs)?;
        if self.familia < Familia::Volta {
            // Dónde ve PFIFO los USERD por el BAR1.
            regs.escribir32(0x00_2254, 0x1000_0000 | ((self.bloque + USERD) >> 12) as u32);
        }
        self.pfifo = true;
        Ok(())
    }

    /// Arma el canal y lo pone a andar, con PFIFO en marcha.
    fn encender(&mut self, regs: &Registros, bar1: &Memoria) -> Result<(), Fallo> {
        if self.encendido {
            return Ok(());
        }
        let bloque = self.bloque;
        if !self.pfifo {
            self.encender_pfifo(regs)?;
        } else if let (Some(b), false) = (self.motor.reinicio, self.motor.con_graficos) {
            // Tras un fallo se reinicia solo este motor: PFIFO lo usan otros.
            regs.cambiar32(0x00_0200, 1u32 << b, 0);
            regs.asentar(0x00_0200);
            regs.cambiar32(0x00_0200, 1u32 << b, 1u32 << b);
            regs.asentar(0x00_0200);
            if self.familia < Familia::Volta {
                regs.escribir32(0x00_262c, 1 << self.motor.lista);
            }
        }
        mem::rellenar(regs, bloque, USERD, 0);
        mem::rellenar(regs, self.userd(), POR_CANAL, 0);
        self.paginas(regs);
        self.ramfc(regs);
        mem::asentar(regs)?;
        self.invalidar_tlb(regs)?;
        let canal = CANAL as usize * 8;
        let instancia = bloque + INSTANCIA;
        if self.familia == Familia::Kepler {
            regs.cambiar32(0x80_0004 + canal, 0x000f_0000, self.motor.lista << 16);
        }
        regs.escribir32(0x80_0000 + canal, 0x8000_0000 | (instancia >> 12) as u32);
        regs.cambiar32(0x80_0004 + canal, 0x0000_0400, 0x0000_0400);
        self.entrar_en_lista(regs)?;
        self.puesto = 0;
        self.encendido = true;
        // Lo primero del canal: decir qué clase va en el subcanal.
        let clase = self.clase;
        self.mandar(regs, bar1, &[(0x000, &[clase])])?;
        Ok(())
    }

    /// Las tablas que mapean el bloque en `VIRTUAL`.
    fn paginas(&self, regs: &Registros) {
        let b = self.bloque;
        let w64 = |d: u64, v: u64| {
            mem::escribir32(regs, d, v as u32);
            mem::escribir32(regs, d + 4, (v >> 32) as u32);
        };
        // Solo lo que el canal toca: semáforo, anillo y órdenes.
        let mapeadas = (SEMAFORO..PAGINAS).step_by(0x1000);
        if self.familia >= Familia::Pascal {
            // Formato de dos niveles de 64 KiB (versión 2): PD3, PD2, PD1,
            // PD0 doble y tabla chica.
            let (pd3, pd2, pd1, pd0, spt) =
                (b + PAGINAS, b + PAGINAS + 0x1000, b + PAGINAS + 0x2000, b + PAGINAS + 0x3000, b + PAGINAS + 0x4000);
            let pde = |t: u64| 1u64 << 1 | t >> 4;
            w64(pd3, pde(pd2));
            w64(pd2, pde(pd1));
            w64(pd1, pde(pd0));
            // La mitad alta de la entrada doble es la tabla de páginas chicas.
            w64(pd0 + 8, pde(spt));
            for d in mapeadas {
                w64(spt + ((VIRTUAL + d) >> 12) * 8, (b + d) >> 4 | 1);
            }
        } else {
            let (pgd, spt) = (b + PAGINAS, b + PAGINAS + 0x1_0000);
            // Tabla de páginas chicas en VRAM, en la mitad alta de la entrada.
            w64(pgd, 1u64 << 32 | spt << 24);
            for d in mapeadas {
                w64(spt + ((VIRTUAL + d) >> 12) * 8, (b + d) >> 8 | 1);
            }
        }
    }

    /// El bloque de instancia: RAMFC y la base de las páginas.
    fn ramfc(&self, regs: &Registros) {
        let b = self.bloque;
        let inst = b + INSTANCIA;
        let w = |d: u64, v: u32| mem::escribir32(regs, inst + d, v);
        let userd = self.userd();
        let gpfifo = VIRTUAL + GPFIFO;
        let volta = self.familia == Familia::Volta;
        w(0x08, userd as u32);
        w(0x0c, (userd >> 32) as u32);
        w(0x10, 0x0000_face);
        w(0x30, if volta { 0x7fff_f902 } else { 0xffff_f902 });
        w(0x48, gpfifo as u32);
        w(0x4c, (gpfifo >> 32) as u32 | ENTRADAS.trailing_zeros() << 16);
        w(0x84, 0x2040_0000);
        w(0x94, 0x3000_0fff);
        // Con privilegio: el CE puede usar direcciones físicas.
        w(0xe4, 0x0000_0020);
        w(0xe8, CANAL);
        if volta {
            w(0xf4, 0x0000_1100);
            w(0xf8, 0x1000_3080);
        } else {
            w(0x9c, 0x0000_0100);
            w(0xac, 0x0000_001f);
            w(0xb8, 0xf800_0000);
            w(0xf8, 0x1000_3080);
            w(0xfc, 0x1000_0010);
        }
        let pdb = b + PAGINAS;
        let mut base = pdb;
        if self.familia >= Familia::Pascal {
            // Versión 2 de las tablas, con páginas grandes de 64 KiB.
            base |= 1 << 10 | 1 << 11;
        }
        w(0x200, base as u32);
        w(0x204, (base >> 32) as u32);
        // Límite del espacio: 128 MiB.
        let limite: u64 = (128 << 20) - 1;
        w(0x208, limite as u32);
        w(0x20c, (limite >> 32) as u32);
        if volta {
            // El subcontexto 0 usa las mismas tablas; los demás, ninguna.
            w(0x21c, 0);
            for i in 0..64u64 {
                let (lo, hi) = if i == 0 { (base as u32, (base >> 32) as u32) } else { (1, 1) };
                w(0x2a0 + i * 0x10, lo);
                w(0x2a4 + i * 0x10, hi);
                w(0x2a8 + i * 0x10, 0);
            }
            w(0x298, 1);
            w(0x29c, 0);
        }
    }

    fn invalidar_tlb(&self, regs: &Registros) -> Result<(), Fallo> {
        let pdb = self.bloque + PAGINAS;
        if !espera::hasta(100_000, || regs.leer32(0x10_0c80) & 0x00ff_0000 != 0) {
            return Err(Fallo::plazo("la MMU no acepta invalidar"));
        }
        regs.escribir32(0x10_0cb8, ((pdb >> 12) << 4) as u32);
        regs.escribir32(0x10_0cbc, 0x8000_0001);
        if !espera::hasta(100_000, || regs.leer32(0x10_0c80) & 0x0000_8000 != 0) {
            return Err(Fallo::plazo("la MMU no termina de invalidar"));
        }
        Ok(())
    }

    fn entrar_en_lista(&self, regs: &Registros) -> Result<(), Fallo> {
        let mut canales = alloc::vec![self.miembro()];
        canales.extend_from_slice(&self.vecinos);
        // Con gráficos en la lista van en grupos, como los pone su motor.
        let grupos = !self.vecinos.is_empty() && self.familia >= Familia::Pascal;
        poner_lista(regs, self.familia, self.bloque + LISTA, self.motor.lista, &canales, grupos)
    }

    /// La valla que el motor ya escribió.
    fn leer_cumplida(&mut self, regs: &Registros) -> u64 {
        if self.encendido {
            let sem = mem::leer32(regs, self.bloque + SEMAFORO);
            let avance = sem.wrapping_sub(self.cumplida as u32);
            if u64::from(avance) <= self.mandada.saturating_sub(self.cumplida) {
                self.cumplida += u64::from(avance);
            }
        }
        self.cumplida
    }

    /// Escribe las órdenes en un trozo, lo anota en el anillo y avisa.
    fn mandar(&mut self, regs: &Registros, bar1: &Memoria, ordenes: &[(u32, &[u32])]) -> Result<(), Fallo> {
        let envio = u64::from(self.puesto);
        let trozo = self.bloque + EMPUJE + (envio % TROZOS) * PALABRAS_TROZO * 4;
        let mut n = 0u64;
        let mut poner = |v: u32| -> Result<(), Fallo> {
            if n >= PALABRAS_TROZO {
                return Err(Fallo::protocolo("las órdenes de copia no caben en su trozo"));
            }
            mem::escribir32(regs, trozo + n * 4, v);
            n += 1;
            Ok(())
        };
        for &(metodo, datos) in ordenes {
            // Método creciente: cuántos datos, subcanal y método en palabras.
            poner(1 << 29 | (datos.len() as u32) << 16 | SUBCANAL << 13 | metodo >> 2)?;
            for &d in datos {
                poner(d)?;
            }
        }
        let va = VIRTUAL + (trozo - self.bloque);
        let entrada = va | n << 42;
        let donde = self.bloque + GPFIFO + envio % u64::from(ENTRADAS) * 8;
        mem::escribir32(regs, donde, entrada as u32);
        mem::escribir32(regs, donde + 4, (entrada >> 32) as u32);
        mem::asentar(regs)?;
        self.puesto = self.puesto.wrapping_add(1);
        let put = self.puesto % ENTRADAS;
        let userd = self.userd();
        if self.familia < Familia::Volta {
            // `GP_PUT` por el BAR1, que PFIFO vigila.
            bar1.escribir(userd + 0x8c, &put.to_le_bytes()).map_err(|e| Fallo::sistema("MemoriaEscribir", e))?;
        } else {
            mem::escribir32(regs, userd + 0x8c, put);
            mem::asentar(regs)?;
            // Timbre de usuario: el número del canal.
            regs.escribir32(0x81_0090, CANAL);
        }
        Ok(())
    }

    /// La última valla mandada.
    pub fn ultima(&self) -> u64 {
        self.mandada
    }

    /// Manda una transferencia y da su valla.
    pub fn transferir(&mut self, regs: &Registros, bar1: &Memoria, r: &Rectangulo) -> Result<u64, Fallo> {
        self.encender(regs, bar1)?;
        // Que no haya más envíos en vuelo que trozos.
        let tope = self.mandada.saturating_sub(TROZOS - 2);
        if self.leer_cumplida(regs) < tope {
            self.esperar(regs, tope, PLAZO_US)?;
        }
        self.mandada += 1;
        let valla = self.mandada;
        let semaforo = VIRTUAL + SEMAFORO;
        // Semáforo, fuente y destino físicos, líneas con paso.
        let mut lanzar = 2 | 1 << 2 | 1 << 3 | 1 << 7 | 1 << 8 | 1 << 9 | 1 << 13;
        let destino = [(r.destino.direccion >> 32) as u32, r.destino.direccion as u32];
        let modo = |sistema: bool| u32::from(sistema);
        let sem = [(semaforo >> 32) as u32, semaforo as u32, valla as u32];
        let resultado = match r.origen {
            None => {
                let componentes = if r.bytes == 2 { 1u32 << 16 } else { 3 << 16 };
                // Relleno: la constante A en un componente por píxel.
                lanzar |= 1 << 10;
                self.mandar(
                    regs,
                    bar1,
                    &[
                        (0x700, &[r.color]),
                        (0x708, &[4 | componentes]),
                        (0x408, &destino),
                        (0x414, &[r.destino.paso]),
                        (0x418, &[r.ancho, r.alto]),
                        (0x264, &[modo(r.destino.sistema)]),
                        (0x240, &sem),
                        (0x300, &[lanzar]),
                    ],
                )
            }
            Some(o) => {
                lanzar |= 1 << 12;
                let origen = [(o.direccion >> 32) as u32, o.direccion as u32];
                self.mandar(
                    regs,
                    bar1,
                    &[
                        (0x400, &[origen[0], origen[1], destino[0], destino[1]]),
                        (0x410, &[o.paso, r.destino.paso, r.ancho * r.bytes, r.alto]),
                        (0x260, &[modo(o.sistema), modo(r.destino.sistema)]),
                        (0x240, &sem),
                        (0x300, &[lanzar]),
                    ],
                )
            }
        };
        if let Err(f) = resultado {
            self.mandada -= 1;
            return Err(f);
        }
        Ok(valla)
    }

    /// Espera a que se cumpla `valla`. Si vence el plazo, recupera el motor.
    pub fn esperar(&mut self, regs: &Registros, valla: u64, plazo_us: u64) -> Result<(), Fallo> {
        if valla > self.mandada {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, format!("la valla {valla} no existe")));
        }
        if valla > self.desde && valla <= self.perdida {
            return Err(Fallo::protocolo(format!("la operación de la valla {valla} se perdió al recuperar el motor de copia")));
        }
        let plazo_us = plazo_us.min(PLAZO_US * 5);
        if espera::hasta(plazo_us, || self.leer_cumplida(regs) >= valla) {
            return Ok(());
        }
        if plazo_us < PLAZO_US {
            return Err(Fallo::plazo("la copia no terminó todavía"));
        }
        let estado = self.errores(regs);
        self.perder(regs);
        Err(Fallo::plazo(&format!("el motor de copia no contesta ({estado})")))
    }

    pub fn terminar(&mut self, regs: &Registros) -> Result<(), Fallo> {
        let mandada = self.mandada;
        if self.leer_cumplida(regs) >= mandada {
            return Ok(());
        }
        self.esperar(regs, mandada, PLAZO_US)
    }

    /// Lo que dicen PFIFO y los PBDMA de un fallo.
    fn errores(&self, regs: &Registros) -> String {
        let mut texto = format!(
            "NV_PFIFO_INTR {:#010x}, canal {:#010x}",
            regs.leer32(0x00_2100),
            regs.leer32(0x80_0004 + CANAL as usize * 8)
        );
        let pbdmas = regs.leer32(0x00_0204).count_ones().min(8) as usize;
        for p in 0..pbdmas {
            let base = 0x04_0000 + p * 0x2000;
            let intr = regs.leer32(base + 0x108);
            if intr != 0 {
                texto.push_str(&format!(
                    ", PBDMA {p} intr {intr:#010x} método {:#010x} dato {:#010x}",
                    regs.leer32(base + 0x0c0),
                    regs.leer32(base + 0x0c4)
                ));
            }
        }
        texto
    }

    /// Para el canal y da por perdido lo que estaba en vuelo; el próximo envío
    /// lo vuelve a armar.
    pub fn perder(&mut self, regs: &Registros) {
        if self.encendido {
            let canal = CANAL as usize * 8;
            regs.cambiar32(0x80_0004 + canal, 0x0000_0800, 0x0000_0800);
            regs.escribir32(0x00_2634, CANAL);
            espera::hasta(100_000, || regs.leer32(0x00_2634) & 0x0010_0000 == 0);
            regs.escribir32(0x80_0000 + canal, 0);
        }
        self.encendido = false;
        // Si nadie más lo usa, el próximo encendido reinicia PFIFO entero.
        if !self.compartido {
            self.pfifo = false;
        }
        if self.mandada > self.cumplida {
            (self.desde, self.perdida) = (self.cumplida, self.mandada);
            self.cumplida = self.mandada;
        }
    }
}
