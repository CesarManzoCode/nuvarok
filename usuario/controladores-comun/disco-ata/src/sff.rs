//! El canal de registros heredado de ATA: bloque de órdenes, registro de
//! control y, si lo tiene, DMA de bus maestro con tabla de PRD. Lo usan los
//! controladores IDE y los SATA que se presentan así. Se sondea; con la
//! interrupción del canal se duerme hasta ella, y el estado manda igual: una
//! interrupción perdida solo atrasa.

use alloc::boxed::Box;
use alloc::format;
use core::cell::Cell;

use biblioteca::manija::Interrupcion;
use biblioteca::tiempo::{Duracion, Instante, plazo_en};
use controlador::buses::acpi::PuertosEs;

use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, RegistrosAta, Sentido};
use controlador::pci::dma::{self, Coherente, Dma, Tramo};
use controlador::Fallo;

use crate::{Clase, Corte, Final, MAX_TRANSFERENCIA, Protocolo, Tarea, estado, fallo_ata};

/// Registros del bloque de órdenes.
pub mod reg {
    pub const DATO: u8 = 0;
    pub const ERROR: u8 = 1;
    pub const CARACTERISTICAS: u8 = 1;
    pub const CUENTA: u8 = 2;
    pub const LBA_BAJO: u8 = 3;
    pub const LBA_MEDIO: u8 = 4;
    pub const LBA_ALTO: u8 = 5;
    pub const APARATO: u8 = 6;
    pub const ESTADO: u8 = 7;
    pub const ORDEN: u8 = 7;
}

const NIEN: u8 = 0x02;
const SRST: u8 = 0x04;
const HOB: u8 = 0x80;

/// Bits del estado del DMA de bus maestro, como los da `Canal::dma_estado`.
pub const DMA_ACTIVO: u8 = 0x01;
pub const DMA_ERROR: u8 = 0x02;
pub const DMA_INTERRUPCION: u8 = 0x04;

/// El acceso a los registros de un canal, por puertos o por memoria.
pub trait Canal: Send {
    fn leer(&self, registro: u8) -> u8;
    fn escribir(&self, registro: u8, valor: u8);
    fn leer_dato(&self) -> u16;
    fn escribir_dato(&self, valor: u16);
    /// El estado sin efectos sobre la interrupción.
    fn estado_alterno(&self) -> u8;
    fn control(&self, valor: u8);
    fn hay_dma(&self) -> bool;
    /// Deja el motor parado, con la tabla puesta y el sentido elegido.
    fn dma_preparar(&self, tabla: u32, al_leer: bool);
    fn dma_arrancar(&self, al_leer: bool);
    fn dma_parar(&self);
    fn dma_estado(&self) -> u8;
    /// Lo que va en la cuenta de una entrada de PRD. 0 quiere decir 64 KiB.
    fn cuenta_prd(&self, largo: u32) -> u32 {
        largo & 0xffff
    }
}

/// Un canal por puertos de E/S. El DMA de bus maestro ocupa 8 por canal.
pub struct Puertos {
    pub ordenes: Box<dyn PuertosEs>,
    pub control: Box<dyn PuertosEs>,
    pub desfase_control: u16,
    pub motor: Option<Box<dyn PuertosEs>>,
    pub desfase_motor: u16,
}

impl Puertos {
    fn motor_leer(&self, d: u16) -> u8 {
        self.motor.as_ref().and_then(|m| m.leer8(self.desfase_motor + d).ok()).unwrap_or(0)
    }

    fn motor_escribir(&self, d: u16, v: u8) {
        if let Some(m) = self.motor.as_ref() {
            // Fallar aquí es salirse del BAR, ya comprobado al abrirlo.
            let _ = m.escribir8(self.desfase_motor + d, v);
        }
    }
}

impl Canal for Puertos {
    fn leer(&self, registro: u8) -> u8 {
        self.ordenes.leer8(u16::from(registro)).unwrap_or(0xff)
    }
    fn escribir(&self, registro: u8, valor: u8) {
        let _ = self.ordenes.escribir8(u16::from(registro), valor);
    }
    fn leer_dato(&self) -> u16 {
        self.ordenes.leer16(0).unwrap_or(0xffff)
    }
    fn escribir_dato(&self, valor: u16) {
        let _ = self.ordenes.escribir16(0, valor);
    }
    fn estado_alterno(&self) -> u8 {
        self.control.leer8(self.desfase_control).unwrap_or(0xff)
    }
    fn control(&self, valor: u8) {
        let _ = self.control.escribir8(self.desfase_control, valor);
    }
    fn hay_dma(&self) -> bool {
        self.motor.is_some()
    }
    fn dma_preparar(&self, tabla: u32, al_leer: bool) {
        self.motor_escribir(0, 0);
        if let Some(m) = self.motor.as_ref() {
            let _ = m.escribir32(self.desfase_motor + 4, tabla);
        }
        // Error e interrupción se borran escribiendo un uno.
        let e = self.motor_leer(2);
        self.motor_escribir(2, e | 0x06);
        self.motor_escribir(0, if al_leer { 0x08 } else { 0 });
    }
    fn dma_arrancar(&self, al_leer: bool) {
        self.motor_escribir(0, if al_leer { 0x09 } else { 0x01 });
    }
    fn dma_parar(&self) {
        let v = self.motor_leer(0);
        self.motor_escribir(0, v & !0x01);
    }
    fn dma_estado(&self) -> u8 {
        self.motor_leer(2)
    }
}

/// Lo más que se duerme sin mirar el estado: con una interrupción que ya llegó a
/// tiempo y con una de la que todavía no se sabe.
const SIESTA_US: u64 = 10_000;
const SIESTA_DUDOSA_US: u64 = 500;
/// Antes de dormir se dan vueltas: muchas órdenes acaban aquí.
const GIRO_US: u64 = 50;

/// La interrupción del canal.
struct Linea {
    irq: Interrupcion,
    /// La última espera la terminó ella y no el reloj.
    cumple: Cell<bool>,
}

pub struct Sff<C: Canal> {
    pub canal: C,
    /// Tabla de PRD y memoria de paso; `None` si el canal no hace DMA.
    memoria: Option<(Coherente, Coherente)>,
    /// Lo que deja de esperar cuando otro hilo lo pide.
    pub corte: Corte,
    linea: Option<Linea>,
}

impl<C: Canal> Sff<C> {
    pub fn nuevo(canal: C, dma: Option<&Dma>) -> Result<Sff<C>, Fallo> {
        let memoria = match dma {
            Some(d) if canal.hay_dma() => {
                let tabla = d.coherente(4096)?;
                let tampon = d.coherente(MAX_TRANSFERENCIA)?;
                crate::bajo32(tabla.bus())?;
                crate::bajo32(tampon.bus_en(MAX_TRANSFERENCIA))?;
                Some((tabla, tampon))
            }
            _ => None,
        };
        Ok(Sff { canal, memoria, corte: Corte::default(), linea: None })
    }

    /// Con la interrupción propia de este canal, que no comparte con nadie.
    pub fn con_interrupcion(mut self, irq: Interrupcion) -> Sff<C> {
        self.linea = Some(Linea { irq, cumple: Cell::new(false) });
        self
    }

    /// Lo que va siempre en el registro de control.
    fn base_control(&self) -> u8 {
        if self.linea.is_some() { 0 } else { NIEN }
    }

    /// Espera a `listo()` durmiendo hasta la interrupción, si la hay.
    fn aguardar(&self, plazo_us: u64, mut listo: impl FnMut() -> bool) -> bool {
        let Some(l) = self.linea.as_ref() else { return espera::hasta(plazo_us, listo) };
        let (inicio, fin) = (Instante::ahora(), Instante::ahora().mas(Duracion::desde_us(plazo_us)));
        let giro = inicio.mas(Duracion::desde_us(GIRO_US));
        while !listo() {
            if fin.vencido() {
                return listo();
            }
            if !giro.vencido() {
                core::hint::spin_loop();
                continue;
            }
            let siesta = if l.cumple.get() { SIESTA_US } else { SIESTA_DUDOSA_US };
            let llego = l.irq.esperar_disparo(plazo_en(Duracion::desde_us(siesta.min(plazo_us)))).is_ok();
            if llego {
                let _ = l.irq.confirmar();
            }
            // Si el reloj la despierta y ya estaba, la interrupción no llegó.
            if llego || listo() {
                l.cumple.set(llego);
            }
        }
        true
    }

    pub fn hay_dma(&self) -> bool {
        self.memoria.is_some()
    }

    /// Los 400 ns que tarda el aparato en mostrar su estado.
    fn pausa(&self) {
        for _ in 0..4 {
            let _ = self.canal.estado_alterno();
        }
        espera::pausa_us(1);
    }

    fn esperar(&self, que: &str, plazo_ms: u32, mascara: u8, valor: u8) -> Result<u8, FalloOrden> {
        let mut e = 0;
        let listo = self.aguardar(u64::from(plazo_ms) * 1000, || {
            e = self.canal.estado_alterno();
            e & mascara == valor || self.corte.corta()
        });
        if listo && self.linea.is_some() {
            // Leer el estado baja la señal: la siguiente vuelve a tener flanco. Tras
            // un DMA lo hace `registros`, con el motor ya parado.
            let _ = self.canal.leer(reg::ESTADO);
        }
        if self.corte.corta() && e & mascara != valor {
            Err(FalloOrden::nuevo(ClaseFallo::Cancelada, format!("{}: se dejó de esperar (estado {:#04x})", que, e)))
        } else if listo {
            Ok(e)
        } else {
            Err(FalloOrden::nuevo(ClaseFallo::Plazo, format!("{}: el estado quedó en {:#04x} tras {} ms", que, e, plazo_ms)))
        }
    }

    fn seleccionar(&self, esclavo: bool, bits: u8, plazo_ms: u32) -> Result<(), FalloOrden> {
        self.esperar("antes de elegir el aparato", plazo_ms, estado::BSY | estado::DRQ, 0)?;
        // El control antes que el aparato: en algún chip escribir aquel borra este.
        self.canal.control(self.base_control());
        self.canal.escribir(reg::APARATO, 0xa0 | bits | u8::from(esclavo) << 4);
        self.pausa();
        self.esperar("al elegir el aparato", plazo_ms, estado::BSY | estado::DRQ, 0).map(|_| ())
    }

    /// Reinicio por SRST. Afecta a los dos aparatos del canal.
    pub fn reiniciar(&self) -> Result<(), Fallo> {
        if self.memoria.is_some() {
            self.canal.dma_parar();
        }
        self.canal.control(NIEN);
        self.canal.control(NIEN | SRST);
        espera::pausa_us(20);
        self.canal.control(NIEN);
        espera::pausa_ms(3);
        let e = self.canal.estado_alterno();
        // Un canal sin nada: el bus queda alto.
        if e == 0xff || e == 0x7f {
            return Ok(());
        }
        self.esperar("tras el reinicio del canal", 15_000, estado::BSY, 0).map(|_| ()).map_err(|f| Fallo::plazo(&f.texto))
    }

    /// Reinicia el canal y dice qué es el aparato por su firma.
    pub fn detectar(&self, esclavo: bool) -> Result<Clase, Fallo> {
        self.reiniciar()?;
        let e = self.canal.estado_alterno();
        if e == 0xff || e == 0x7f {
            return Ok(Clase::Nada);
        }
        self.canal.escribir(reg::APARATO, 0xa0 | u8::from(esclavo) << 4);
        self.pausa();
        // Sin aparato, el registro no guarda lo escrito o el estado queda en cero.
        self.canal.escribir(reg::CUENTA, 0x55);
        self.canal.escribir(reg::LBA_BAJO, 0xaa);
        if self.canal.leer(reg::CUENTA) != 0x55 || self.canal.leer(reg::LBA_BAJO) != 0xaa {
            return Ok(Clase::Nada);
        }
        self.reiniciar()?;
        self.canal.escribir(reg::APARATO, 0xa0 | u8::from(esclavo) << 4);
        self.pausa();
        let cuenta = self.canal.leer(reg::CUENTA);
        let lba = u32::from(self.canal.leer(reg::LBA_BAJO))
            | u32::from(self.canal.leer(reg::LBA_MEDIO)) << 8
            | u32::from(self.canal.leer(reg::LBA_ALTO)) << 16;
        let clase = Clase::de_firma(cuenta, lba);
        // Un disco listo tiene DRDY; un esclavo ausente responde con estado 0.
        if clase == Clase::Ata && self.canal.estado_alterno() == 0 {
            return Ok(Clase::Nada);
        }
        Ok(clase)
    }

    fn registros(&self, extendida: bool) -> RegistrosAta {
        let e = self.canal.leer(reg::ESTADO);
        let c = &self.canal;
        let mut r = RegistrosAta {
            orden: e,
            caracteristicas: u16::from(c.leer(reg::ERROR)),
            cuenta: u16::from(c.leer(reg::CUENTA)),
            lba: u64::from(c.leer(reg::LBA_BAJO)) | u64::from(c.leer(reg::LBA_MEDIO)) << 8 | u64::from(c.leer(reg::LBA_ALTO)) << 16,
            aparato: c.leer(reg::APARATO),
            auxiliar: 0,
        };
        if extendida {
            c.control(self.base_control() | HOB);
            r.cuenta |= u16::from(c.leer(reg::CUENTA)) << 8;
            r.lba |= u64::from(c.leer(reg::LBA_BAJO)) << 24 | u64::from(c.leer(reg::LBA_MEDIO)) << 32 | u64::from(c.leer(reg::LBA_ALTO)) << 40;
            c.control(self.base_control());
        } else {
            r.lba |= u64::from(r.aparato & 0x0f) << 24;
        }
        r
    }

    fn cargar(&self, r: &RegistrosAta, extendida: bool) {
        let c = &self.canal;
        let l = r.lba.to_le_bytes();
        if extendida {
            c.escribir(reg::CARACTERISTICAS, (r.caracteristicas >> 8) as u8);
            c.escribir(reg::CUENTA, (r.cuenta >> 8) as u8);
            c.escribir(reg::LBA_BAJO, l[3]);
            c.escribir(reg::LBA_MEDIO, l[4]);
            c.escribir(reg::LBA_ALTO, l[5]);
        }
        c.escribir(reg::CARACTERISTICAS, r.caracteristicas as u8);
        c.escribir(reg::CUENTA, r.cuenta as u8);
        c.escribir(reg::LBA_BAJO, l[0]);
        c.escribir(reg::LBA_MEDIO, l[1]);
        c.escribir(reg::LBA_ALTO, l[2]);
    }

    /// Arma la tabla de PRD sobre la memoria de paso. Entradas de hasta 64 KiB
    /// que no cruzan un múltiplo de 64 KiB.
    fn tabla(&self, largo: usize) -> Result<u32, FalloOrden> {
        let Some((tabla, tampon)) = self.memoria.as_ref() else {
            return Err(FalloOrden::no_soportado("DMA en este canal"));
        };
        let partes = dma::partir(&[Tramo { bus: tampon.bus(), largo }], 0x10000, 0x10000);
        let ultima = partes.len().saturating_sub(1);
        for (i, t) in partes.iter().enumerate().take(512) {
            tabla.escribir::<u32>(i * 8, t.bus as u32);
            let fin = if i == ultima { 0x8000_0000 } else { 0 };
            tabla.escribir::<u32>(i * 8 + 4, self.canal.cuenta_prd(t.largo as u32) | fin);
        }
        dma::publicar();
        Ok(tabla.bus() as u32)
    }

    /// Espera el fin de una orden con DMA y detiene el motor, haya ido como haya ido.
    fn fin_dma(&self, plazo_ms: u32) -> Result<u8, FalloOrden> {
        self.pausa();
        let mut ultimo = 0;
        let listo = self.aguardar(u64::from(plazo_ms) * 1000, || {
            ultimo = self.canal.dma_estado();
            ultimo & DMA_ERROR != 0 || self.canal.estado_alterno() & (estado::BSY | estado::DRQ) == 0 || self.corte.corta()
        });
        let dma_estado = self.canal.dma_estado();
        self.canal.dma_parar();
        dma::recoger();
        if self.corte.corta() && self.canal.estado_alterno() & (estado::BSY | estado::DRQ) != 0 {
            return Err(FalloOrden::nuevo(ClaseFallo::Cancelada, "DMA: se dejó de esperar"));
        }
        if !listo {
            return Err(FalloOrden::nuevo(
                ClaseFallo::Plazo,
                format!("DMA: estado {:#04x}, motor {:#04x} tras {} ms", self.canal.estado_alterno(), ultimo, plazo_ms),
            ));
        }
        if dma_estado & DMA_ERROR != 0 {
            return Err(FalloOrden::nuevo(ClaseFallo::Enlace, format!("DMA: el motor acusó un error ({:#04x})", dma_estado)));
        }
        Ok(dma_estado)
    }

    fn pio_leer(&self, b: &mut [u8]) {
        for par in b.chunks_mut(2) {
            let v = self.canal.leer_dato().to_le_bytes();
            for (d, o) in par.iter_mut().zip(v) {
                *d = o;
            }
        }
    }

    fn pio_escribir(&self, b: &[u8]) {
        for par in b.chunks(2) {
            let v = [par.first().copied().unwrap_or(0), par.get(1).copied().unwrap_or(0)];
            self.canal.escribir_dato(u16::from_le_bytes(v));
        }
    }

    /// Una orden ATA entera.
    pub fn orden(&self, esclavo: bool, t: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        let plazo = t.plazo_ms.max(1000);
        self.seleccionar(esclavo, t.r.aparato & 0x4f, plazo)?;
        self.cargar(&t.r, t.extendida);
        self.canal.escribir(reg::APARATO, 0xa0 | (t.r.aparato & 0x4f) | u8::from(esclavo) << 4);
        match t.protocolo {
            Protocolo::DmaLeer | Protocolo::DmaEscribir => {
                if datos.is_empty() || datos.len() > MAX_TRANSFERENCIA {
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "largo de DMA inválido"));
                }
                let tabla = self.tabla(datos.len())?;
                let al_leer = t.protocolo == Protocolo::DmaLeer;
                if !al_leer && let Some((_, m)) = self.memoria.as_ref() {
                    m.copiar_a(0, datos);
                    dma::publicar();
                }
                self.canal.dma_preparar(tabla, al_leer);
                self.canal.escribir(reg::ORDEN, t.r.orden);
                self.pausa();
                self.canal.dma_arrancar(al_leer);
                let motor = self.fin_dma(plazo)?;
                let r = self.registros(t.extendida);
                if r.orden & (estado::ERR | estado::DF) != 0 {
                    return Err(fallo_ata("orden con DMA", r));
                }
                if motor & DMA_ACTIVO != 0 {
                    return Err(FalloOrden::nuevo(ClaseFallo::Enlace, "el aparato terminó antes de mover todos los datos"));
                }
                if al_leer && let Some((_, m)) = self.memoria.as_ref() {
                    m.copiar_de(0, datos);
                }
                Ok(r)
            }
            Protocolo::SinDatos => {
                self.canal.escribir(reg::ORDEN, t.r.orden);
                self.pausa();
                self.esperar("orden sin datos", plazo, estado::BSY, 0)?;
                let r = self.registros(t.extendida);
                if r.orden & (estado::ERR | estado::DF) != 0 {
                    return Err(fallo_ata("orden sin datos", r));
                }
                Ok(r)
            }
            Protocolo::PioLeer | Protocolo::PioEscribir => {
                self.canal.escribir(reg::ORDEN, t.r.orden);
                self.pausa();
                let escribe = t.protocolo == Protocolo::PioEscribir;
                for bloque in datos.chunks_mut(512) {
                    let e = self.esperar("PIO", plazo, estado::BSY, 0)?;
                    if e & (estado::ERR | estado::DF) != 0 {
                        return Err(fallo_ata("orden PIO", self.registros(t.extendida)));
                    }
                    self.esperar("PIO (esperando datos)", plazo, estado::BSY | estado::DRQ, estado::DRQ)?;
                    if escribe {
                        self.pio_escribir(bloque);
                    } else {
                        self.pio_leer(bloque);
                    }
                    self.pausa();
                }
                self.esperar("fin de PIO", plazo, estado::BSY, 0)?;
                let r = self.registros(t.extendida);
                if r.orden & (estado::ERR | estado::DF) != 0 {
                    return Err(fallo_ata("orden PIO", r));
                }
                Ok(r)
            }
        }
    }

    /// PACKET: manda el CDB y mueve los datos.
    pub fn paquete(&self, esclavo: bool, cdb: &[u8], sentido: Sentido, datos: &mut [u8], con_dma: bool, plazo_ms: u32) -> Result<Final, FalloOrden> {
        let plazo = plazo_ms.max(5000);
        let con_dma = con_dma && sentido != Sentido::Ninguno && !datos.is_empty() && datos.len() <= MAX_TRANSFERENCIA && self.hay_dma();
        let al_leer = sentido == Sentido::DelAparato;
        self.seleccionar(esclavo, 0, plazo)?;
        self.canal.escribir(reg::CARACTERISTICAS, u8::from(con_dma));
        // Tope de bytes por DRQ en PIO.
        self.canal.escribir(reg::LBA_MEDIO, 0xfe);
        self.canal.escribir(reg::LBA_ALTO, 0xff);
        if con_dma {
            let tabla = self.tabla(datos.len())?;
            if !al_leer && let Some((_, m)) = self.memoria.as_ref() {
                m.copiar_a(0, datos);
                dma::publicar();
            }
            self.canal.dma_preparar(tabla, al_leer);
        }
        self.canal.escribir(reg::ORDEN, ata::mas::orden::PAQUETE);
        self.pausa();
        let e = self.esperar("PACKET", plazo, estado::BSY, 0)?;
        let mut fin = Final { estado: e, error: 0, movidos: 0 };
        if e & estado::ERR != 0 {
            fin.error = self.canal.leer(reg::ERROR);
            return Ok(fin);
        }
        self.esperar("PACKET (esperando el CDB)", plazo, estado::BSY | estado::DRQ, estado::DRQ)?;
        self.pio_escribir(cdb);
        if con_dma {
            self.pausa();
            self.canal.dma_arrancar(al_leer);
            self.fin_dma(plazo)?;
            fin.movidos = datos.len();
            if al_leer && let Some((_, m)) = self.memoria.as_ref() {
                m.copiar_de(0, datos);
            }
        } else {
            // Cada vuelta mueve lo que el aparato diga; con tope para uno que no acaba.
            for _ in 0..=MAX_TRANSFERENCIA / 2 {
                self.pausa();
                let e = self.esperar("datos de PACKET", plazo, estado::BSY, 0)?;
                if e & estado::DRQ == 0 || e & estado::ERR != 0 {
                    break;
                }
                let n = usize::from(self.canal.leer(reg::LBA_MEDIO)) | usize::from(self.canal.leer(reg::LBA_ALTO)) << 8;
                if n == 0 {
                    return Err(FalloOrden::nuevo(ClaseFallo::Aparato, "pide datos pero dice que son cero bytes"));
                }
                let caben = n.min(datos.len().saturating_sub(fin.movidos));
                let trozo = datos.get_mut(fin.movidos..fin.movidos + caben).unwrap_or(&mut []);
                // Las palabras van enteras; lo que sobra se tira o se rellena.
                if al_leer {
                    self.pio_leer(trozo);
                } else {
                    self.pio_escribir(trozo);
                }
                for _ in 0..(n.div_ceil(2)).saturating_sub(caben.div_ceil(2)) {
                    if al_leer {
                        let _ = self.canal.leer_dato();
                    } else {
                        self.canal.escribir_dato(0);
                    }
                }
                fin.movidos += caben;
            }
        }
        fin.estado = self.canal.leer(reg::ESTADO);
        if fin.estado & estado::ERR != 0 {
            fin.error = self.canal.leer(reg::ERROR);
        }
        Ok(fin)
    }
}
