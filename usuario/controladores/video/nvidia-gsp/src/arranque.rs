//! El arranque del GSP: dónde va cada cosa en la memoria de video, la región
//! protegida, la imagen de su sistema y los argumentos. También su descarga,
//! que deja la memoria protegida libre, y la vuelta de una suspensión.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::dma::{Coherente, Dma, Tramos, barrera};
use controlador::{Causa, Fallo, Firmware, espera};

use crate::base::Base;
use crate::chip::Generacion;
use crate::datos::Datos;
use crate::falcon::{self, GSP, SEC2, elegir_firma};
use crate::fsp::{self, Fmc};
use crate::fw::{self, Cargador, Programa, programa_hs, seccion};
use crate::rm::{Internos, Rm};
use crate::rpc::{evento, funcion};
use crate::vbios::Vbios;

const MB: u64 = 1 << 20;
const FRTS: u64 = MB;
const REGISTRO_LOG: usize = 0x10000;
const WPR2_ALTO: usize = 0x1f_a828;

/// Hacia abajo a un múltiplo de `a`, potencia de dos.
fn abajo(v: u64, a: u64) -> u64 {
    v & !(a - 1)
}

/// Una lista de páginas de tres niveles, como la lee el cargador del GSP.
struct Radix {
    raiz: Coherente,
    _medio: Coherente,
    _hojas: Tramos,
}

impl Radix {
    fn de(dma: &Dma, datos: &Tramos) -> Result<Radix, Fallo> {
        const PAGINA: usize = 4096;
        let paginas = datos.largo() / PAGINA;
        let hojas = dma.tramos(paginas * 8)?;
        let medio = dma.coherente(PAGINA)?;
        let raiz = dma.coherente(PAGINA)?;
        if hojas.largo() / PAGINA > PAGINA / 8 {
            return Err(Fallo::protocolo(format!("{:#x} bytes no caben en una lista de tres niveles", datos.largo())));
        }
        let bus = |t: &Tramos, d: usize| t.bus_en(d).ok_or_else(|| Fallo::protocolo("una página sin dirección de bus"));
        for n in 0..paginas {
            hojas.escribir(n * 8, bus(datos, n * PAGINA)?);
        }
        for n in 0..hojas.largo() / PAGINA {
            medio.escribir(n * 8, bus(&hojas, n * PAGINA)?);
        }
        raiz.escribir(0, medio.bus());
        barrera();
        Ok(Radix { raiz, _medio: medio, _hojas: hojas })
    }
}

/// Lo que el GSP ocupa de la memoria de video. En los chips con FSP las
/// direcciones las elige el arranque y las dice el informe.
#[derive(Clone, Copy, Debug, Default)]
pub struct Plano {
    pub total: u64,
    /// La zona de trabajo del BIOS, al final.
    pub vga: u64,
    pub vga_largo: u64,
    /// Donde termina lo protegido.
    fin: u64,
    frts: u64,
    frts_largo: u64,
    cargador: u64,
    imagen: u64,
    monton: u64,
    monton_largo: u64,
    protegida: u64,
    pub libre: u64,
    pub libre_largo: u64,
    pmu: u64,
}

impl Plano {
    fn calcular(b: &Base, imagen: u64, cargador: u64) -> Result<Plano, Fallo> {
        let total = b.memoria_total()?;
        let g = b.chip.generacion;
        let (sistema, base) = match g {
            Generacion::Turing | Generacion::Ga100 => (0, 0x80_0000),
            Generacion::Ampere | Generacion::Ada => (0x160_0000, 0x80_0000),
            Generacion::Gb10x | Generacion::Gb20x => (0x160_0000, 0xe0_0000),
        };
        let gigas = total.div_ceil(1 << 30);
        let monton = sistema + base + (gigas * 0x1_8000).next_multiple_of(MB) + 0x600_0000;
        let mut p = Plano { total, monton_largo: monton, frts_largo: FRTS, ..Plano::default() };
        if b.chip.con_fsp() {
            p.vga_largo = 0x2_0000;
            p.libre_largo = if g == Generacion::Gb20x { 0x22_0000 } else { 0x20_0000 };
            p.pmu = (0x80_0000u64 + 0x100_0000 + 0x1000).next_multiple_of(0x2_0000);
            return Ok(p);
        }
        let tope = total - MB;
        let v = b.r.leer32(0x62_5f04);
        p.vga = if g == Generacion::Ga100 || v & 8 == 0 {
            tope
        } else {
            let donde = u64::from(v & 0xffff_ff00) << 8;
            if donde < tope { total - 0x2_0000 } else { donde }
        };
        if p.vga >= total {
            return Err(Fallo::protocolo(format!("la zona del BIOS empezaría en {:#x}, fuera de los {:#x} bytes", p.vga, total)));
        }
        p.vga_largo = total - p.vga;
        let mut bios = p.vga;
        if g == Generacion::Ga100 {
            // El BIOS puede haber cerrado el final de la memoria para reparar filas.
            p.frts_largo = 0;
            if b.r.leer32(0x1f_a7c8) & 1 != 0 {
                let desde = u64::from(b.r.leer32(0x1f_a82c) >> 4) << 12;
                let hasta = u64::from(b.r.leer32(0x1f_a830) >> 4) << 12;
                if hasta >= desde && desde != 0 {
                    bios = bios.min(desde);
                }
            }
        }
        let resta = |a: u64, b: u64| a.checked_sub(b).ok_or_else(|| Fallo::protocolo("la memoria de video no alcanza para el GSP"));
        p.fin = abajo(bios, 0x2_0000);
        p.frts = resta(p.fin, p.frts_largo)?;
        p.cargador = abajo(resta(p.frts, cargador)?, 0x1000);
        p.imagen = abajo(resta(p.cargador, imagen)?, 0x1_0000);
        p.monton = abajo(resta(p.imagen, p.monton_largo)?, MB);
        p.monton_largo = abajo(p.imagen - p.monton, MB);
        p.protegida = abajo(resta(p.monton, 256)?, MB);
        p.libre_largo = MB;
        p.libre = resta(p.protegida, p.libre_largo)?;
        Ok(p)
    }

    /// Lo que guarda el GSP de su región protegida al suspender.
    fn guardado(&self) -> Result<usize, Fallo> {
        (self.frts + self.frts_largo)
            .checked_sub(self.libre + self.libre_largo)
            .filter(|n| *n != 0 && *n < 1 << 30)
            .map(|n| n as usize)
            .ok_or_else(|| Fallo::protocolo(format!("no se sabe cuánto guarda el GSP al dormir: {:x?}", self)))
    }
}

/// El informe del GSP ya andando.
#[derive(Clone, Debug, Default)]
pub struct Informe {
    pub nombre: String,
    pub memoria: u64,
    pub tipo_memoria: u32,
    pub ancho_memoria: u32,
    /// Regiones de memoria de video para usar: desde y largo.
    pub regiones: Vec<(u64, u64)>,
    /// Donde termina la última región que el RM deja.
    pub fin_usable: u64,
    pub bar1: u64,
    pub bar2: u64,
    pub portatil: bool,
}

enum Camino {
    /// Hasta Ada: FWSEC hace la región y los booter, en el SEC2, la llenan y la vacían.
    Booter { vbios: Option<Vbios>, generico: Option<Vec<u8>>, cargar: Programa, descargar: Programa, limpiador: Option<Programa> },
    /// Blackwell: el FSP.
    Fsp { fmc: Fmc, argumentos: Coherente },
}

/// Lo guardado para volver de una suspensión.
struct Dormido {
    meta: Coherente,
    _datos: Tramos,
    _lista: Radix,
}

pub struct Arranque {
    camino: Camino,
    pub plano: Plano,
    imagen: Tramos,
    lista: Radix,
    cargador: Coherente,
    version_cargador: u32,
    firma: Coherente,
    meta: Coherente,
    libos: Coherente,
    registros: [Coherente; 3],
    argumentos: Coherente,
    dormido: Option<Dormido>,
    pub version_bios: Option<[u8; 5]>,
}

impl Arranque {
    /// Lee y comprueba todo antes de tocar el GSP.
    pub fn preparar(b: &Base, rm: &Rm, firmware: &Firmware) -> Result<Arranque, Fallo> {
        let leer = |cual: &str| firmware.leer(&b.chip.archivo(cual));
        let elf = leer("gsp")?;
        fw::comprobar_version(&elf)?;
        let programa = seccion(&elf, ".fwimage")?;
        let firma_gsp = seccion(&elf, b.chip.firma)?;
        let imagen = b.dma.tramos(programa.len())?;
        imagen.copiar_a(0, programa);
        let lista = Radix::de(&b.dma, &imagen)?;
        let firma = b.dma.coherente(firma_gsp.len().next_multiple_of(256))?;
        firma.copiar_a(0, firma_gsp);
        let firma_largo = firma_gsp.len().next_multiple_of(256) as u64;

        let c = Cargador::leer(&leer("bootloader")?)?;
        let cargador = b.dma.coherente(c.imagen.len())?;
        cargador.copiar_a(0, &c.imagen);

        let camino = if b.chip.con_fsp() {
            Camino::Fsp { fmc: Fmc::cargar(b, &leer("fmc")?)?, argumentos: b.dma.coherente(4096)? }
        } else {
            let nuevo = b.chip.falcon_nuevo();
            let hs = |cual: &str, nombre: &'static str| {
                programa_hs(&leer(cual)?, nombre, nuevo, |v, m, u, n| elegir_firma(b, v, m, u, n)).map_err(|f| f.en(nombre))
            };
            Camino::Booter {
                // La GA100 no usa FWSEC: su booter hace la región solo.
                vbios: if b.chip.generacion == Generacion::Ga100 { None } else { Some(Vbios::leer(b)?) },
                generico: if b.chip.generacion == Generacion::Turing { Some(leer("gen_bootloader")?) } else { None },
                cargar: hs("booter_load", "el booter de carga")?,
                descargar: hs("booter_unload", "el booter de descarga")?,
                limpiador: if b.chip.generacion == Generacion::Ada { Some(hs("scrubber", "el limpiador de memoria")?) } else { None },
            }
        };
        let version_bios = match &camino {
            Camino::Booter { vbios: Some(v), .. } => Some(v.version),
            _ => None,
        };

        let plano = Plano::calcular(b, programa.len() as u64, c.imagen.len() as u64)?;
        let mut m = Datos::nuevos(256);
        m.p64(0x00, 0xdc3a_ae21_371a_60b3);
        m.p64(0x08, 1);
        m.p64(0x10, lista.raiz.bus());
        m.p64(0x18, programa.len() as u64);
        m.p64(0x20, cargador.bus());
        m.p64(0x28, c.imagen.len() as u64);
        m.p64(0x30, u64::from(c.codigo));
        m.p64(0x38, u64::from(c.datos));
        m.p64(0x40, u64::from(c.manifiesto));
        m.p64(0x48, firma.bus());
        m.p64(0x50, firma_largo);
        m.p64(0x68, plano.libre_largo);
        m.p64(0x80, plano.monton_largo);
        m.p64(0xa0, plano.frts_largo);
        m.p64(0xc0, plano.vga_largo);
        m.p32(0xf4, plano.pmu as u32);
        if !b.chip.con_fsp() {
            m.p64(0x58, plano.libre);
            m.p64(0x60, plano.libre);
            m.p64(0x70, plano.protegida);
            m.p64(0x78, plano.monton);
            m.p64(0x88, plano.imagen);
            m.p64(0x90, plano.cargador);
            m.p64(0x98, plano.frts);
            m.p64(0xa8, plano.fin);
            m.p64(0xb0, plano.total);
            m.p64(0xb8, plano.vga);
        }
        let meta = b.dma.coherente(256)?;
        meta.copiar_a(0, &m.0);

        let libos = b.dma.coherente(4096)?;
        let registros = [b.dma.coherente(REGISTRO_LOG)?, b.dma.coherente(REGISTRO_LOG)?, b.dma.coherente(REGISTRO_LOG)?];
        for r in &registros {
            // Cada registro lleva sus propias páginas detrás del contador.
            for n in 0..REGISTRO_LOG / 4096 {
                r.escribir(8 + n * 8, r.bus_en(n * 4096));
            }
        }
        let argumentos = b.dma.coherente(4096)?;
        let regiones = [
            ("LOGINIT", registros[0].bus(), REGISTRO_LOG),
            ("LOGINTR", registros[1].bus(), REGISTRO_LOG),
            ("LOGRM", registros[2].bus(), REGISTRO_LOG),
            ("RMARGS", argumentos.bus(), 4096),
        ];
        for (n, (nombre, bus, largo)) in regiones.into_iter().enumerate() {
            let id = nombre.bytes().fold(0u64, |id, c| id << 8 | u64::from(c));
            let d = n * 0x20;
            libos.escribir(d, id);
            libos.escribir(d + 8, bus);
            libos.escribir(d + 0x10, largo as u64);
            // Contigua, en memoria del sistema.
            libos.escribir(d + 0x18, [1u8, 1]);
        }
        {
            let mut rpc = rm.rpc.borrow_mut();
            rpc.argumentos = libos.bus();
            rpc.version_cargador = c.version;
        }
        Ok(Arranque {
            camino,
            plano,
            imagen,
            lista,
            cargador,
            version_cargador: c.version,
            firma,
            meta,
            libos,
            registros,
            argumentos,
            dormido: None,
            version_bios,
        })
    }

    fn argumentos_rm(&self, rm: &Rm, retomar: bool) {
        let (bus, paginas, ordenes, respuestas) = rm.rpc.borrow().lugar();
        let mut a = Datos::nuevos(0x48);
        a.p64(0x00, bus);
        a.p32(0x08, paginas);
        a.p64(0x10, ordenes);
        a.p64(0x18, respuestas);
        if retomar {
            a.p32(0x20, 3);
            // Se conservó el estado, y es un cambio de energía.
            a.p32(0x24, 1 | 4);
            a.p8(0x28, 1);
        }
        a.p8(0x30, 1);
        self.argumentos.copiar_a(0, &a.0);
        barrera();
    }

    /// Los primeros mensajes: se dejan en la cola antes de que el GSP exista.
    fn presentar(&self, b: &Base, rm: &Rm) -> Result<(), Fallo> {
        let mut s = Datos::nuevos(0x3a0);
        s.p64(0x00, b.bar0);
        s.p64(0x08, b.bar1);
        s.p64(0x10, b.bar2);
        s.p64(0x48, 0x7fff_ffff_f000);
        s.p32(0x50, if b.chip.con_fsp() { 0x9_2000 } else { 0x8_8000 });
        s.p32(0x54, 0x1000);
        s.p32(0x58, b.identificador);
        s.p32(0x5c, b.subsistema);
        s.p32(0x60, u32::from(b.revision));
        let opciones = ["RMSecBusResetEnable", "RMForcePcieConfigSave", "RMDevidCheckIgnore"];
        let mut t = Datos::nuevos(8 + opciones.len() * 0x10);
        for (n, nombre) in opciones.into_iter().enumerate() {
            let e = 8 + n * 0x10;
            let en = t.largo() as u32;
            t.p32(e, en);
            t.p8(e + 4, 1);
            t.p32(e + 8, 1);
            t.p32(e + 12, 4);
            t.0.extend_from_slice(nombre.as_bytes());
            t.0.push(0);
        }
        let largo = t.largo() as u32;
        t.p32(0, largo);
        t.p32(4, opciones.len() as u32);
        let mut rpc = rm.rpc.borrow_mut();
        rpc.mandar(b, funcion::SISTEMA, &s.0, false)?;
        rpc.mandar(b, funcion::REGISTRO, &t.0, false)
    }

    pub fn region_protegida(b: &Base) -> bool {
        b.r.leer32(WPR2_ALTO) >> 4 != 0
    }

    fn fwsec(&self, b: &Base, reservar: bool) -> Result<(), Fallo> {
        let Camino::Booter { vbios: Some(v), generico, .. } = &self.camino else {
            return Ok(());
        };
        let region = reservar.then_some((self.plano.frts, self.plano.frts_largo));
        let p = v.programa(b, region, generico.as_deref())?;
        GSP.correr(b, &p, Some(0))?;
        // Cada orden deja su error en un registro de los que comparte el BIOS.
        let (registro, error) = if reservar { (0x1438, b.r.leer32(0x1438) >> 16) } else { (0x1454, b.r.leer32(0x1454) & 0xffff) };
        if error != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{} terminó con el error {:#x} (registro {:#x})", p.nombre, error, registro)));
        }
        if reservar {
            let (bajo, alto) = (b.r.leer32(0x1f_a824), b.r.leer32(WPR2_ALTO));
            let desde = u64::from(bajo >> 4) << 12;
            if alto >> 4 == 0 || desde != self.plano.frts {
                return Err(Fallo::protocolo(format!(
                    "FWSEC-FRTS no dejó la región protegida en {:#x}: los registros dan {:#x} y {:#x}",
                    self.plano.frts, bajo, alto
                )));
            }
        }
        Ok(())
    }

    /// Arranca el GSP, o lo retoma si hay algo guardado de una suspensión.
    pub fn arrancar(&mut self, b: &Base, rm: &Rm) -> Result<Informe, Fallo> {
        let retomar = self.dormido.is_some();
        b.fijar_vaciado();
        self.argumentos_rm(rm, retomar);
        if retomar {
            // El RM repone sus colas como estaban: tienen que seguir igual.
            rm.rpc.borrow_mut().muerto = None;
        } else {
            rm.rpc.borrow_mut().preparar();
            self.presentar(b, rm)?;
        }
        let meta = self.dormido.as_ref().map_or(self.meta.bus(), |d| d.meta.bus());
        match &self.camino {
            Camino::Booter { cargar, limpiador, .. } => {
                if !retomar {
                    if Arranque::region_protegida(b) {
                        // Quedó de quien usó la gráfica antes: sin quitarla no se puede empezar.
                        self.quitar_region(b, 0xff | 0xff << 32).map_err(|f| f.en("había un GSP de antes"))?;
                    }
                    self.fwsec(b, true)?;
                    GSP.a_riscv(b)?;
                    GSP.fijar_buzones(b, self.libos.bus());
                    if let Some(p) = limpiador.as_ref().filter(|_| b.r.leer32(0x11_80fc) >> 29 < 3) {
                        SEC2.correr(b, p, None)?;
                        let v = b.r.leer32(0x11_80fc);
                        if v >> 29 < 3 {
                            return Err(Fallo::protocolo(format!("el limpiador de memoria no terminó (0x1180fc = {:#x})", v)));
                        }
                    }
                }
                SEC2.correr(b, cargar, Some(meta))?;
            }
            Camino::Fsp { fmc, argumentos } => {
                fsp::esperar(b)?;
                let mut a = Datos::nuevos(0x50);
                a.p32(0x08, 1);
                a.p32(0x0c, 256);
                a.p64(0x10, meta);
                a.p8(0x24, 1);
                a.p32(0x28, 2);
                a.p64(0x30, self.libos.bus());
                argumentos.copiar_a(0, &a.0);
                barrera();
                let reserva = (self.plano.libre_largo + self.plano.pmu).next_multiple_of(0x20_0000);
                fsp::arrancar_gsp(b, fmc, argumentos.bus(), (!retomar).then_some(reserva))?;
                esperar_apertura(b, argumentos.bus())?;
            }
        }
        let mut rpc = rm.rpc.borrow_mut();
        rpc.despertar(b)?;
        let listo = rpc.esperar(b, evento::LISTO, 0);
        drop(rpc);
        if let Err(f) = listo {
            return Err(f.en(&format!("el GSP no terminó de arrancar{}", self.registro())));
        }
        self.dormido = None;
        self.informe(b, rm)
    }

    fn informe(&mut self, b: &Base, rm: &Rm) -> Result<Informe, Fallo> {
        const LARGO: usize = 0x678;
        let d = rm.rpc.borrow_mut().pedir(b, funcion::INFORME, &[0; LARGO], LARGO)?;
        rm.internos.set(Internos { cliente: d.n32(0x640), aparato: d.n32(0x644), subaparato: d.n32(0x648) });
        let mut i = Informe {
            nombre: d.texto(0x4ec, 64),
            memoria: d.n64(0x4c8),
            tipo_memoria: d.n32(0x4dc),
            ancho_memoria: d.n32(0x4d8),
            regiones: Vec::new(),
            fin_usable: 0,
            bar1: d.n64(0x600),
            bar2: d.n64(0x608),
            portatil: d.n8(0x5f4) != 0,
        };
        for n in 0..(d.n32(0x158) as usize).min(16) {
            let r = 0x160 + n * 0x30;
            let (desde, ultimo) = (d.n64(r), d.n64(r + 8));
            if d.n64(r + 0x10) != 0 || d.n8(r + 0x1e) != 0 {
                continue;
            }
            let Some(fin) = ultimo.checked_add(1).filter(|f| *f > desde && *f <= self.plano.total) else {
                return Err(Fallo::protocolo(format!("el RM da una región de memoria de {:#x} a {:#x}", desde, ultimo)));
            };
            i.fin_usable = fin;
            // Las que sirven para imagen y para comprimir son la memoria general.
            if d.n8(r + 0x1c) != 0 && d.n8(r + 0x1d) != 0 {
                i.regiones.push((desde, fin - desde));
            }
        }
        if i.regiones.is_empty() {
            return Err(Fallo::protocolo("el RM no deja ninguna región de memoria de video"));
        }
        if b.chip.con_fsp() {
            self.plano.libre = d.n64(0x668);
            self.plano.frts = d.n64(0x670);
        }
        Ok(i)
    }

    /// Bytes de memoria del sistema que el RM necesita para guardar lo suyo.
    pub fn para_dormir(&self, fin_usable: u64) -> u64 {
        self.plano.monton_largo + self.plano.vga_largo + self.plano.libre.saturating_sub(fin_usable)
    }

    /// Prepara dónde guarda el GSP su región protegida; da la dirección de su
    /// descripción, que el RM pide al empezar a dormir.
    pub fn preparar_sueno(&mut self, b: &Base) -> Result<u64, Fallo> {
        let datos = b.dma.tramos(self.plano.guardado()?)?;
        let lista = Radix::de(&b.dma, &datos)?;
        let meta = b.dma.coherente(256)?;
        meta.escribir(0x00, 0x8a3b_b9e6_c6c3_9d93u64);
        meta.escribir(0x08, 2u64);
        meta.escribir(0x10, lista.raiz.bus());
        meta.escribir(0x18, self.plano.guardado()? as u64);
        barrera();
        let bus = meta.bus();
        self.dormido = Some(Dormido { meta, _datos: datos, _lista: lista });
        Ok(bus)
    }

    /// La suspensión no llegó a hacerse.
    pub fn olvidar_sueno(&mut self) {
        self.dormido = None;
    }

    pub fn durmiendo(&self) -> bool {
        self.dormido.is_some()
    }

    /// Despide al RM y libera la memoria protegida. Sigue aunque algo falle: lo
    /// que no se pudo queda dicho.
    pub fn descargar(&self, b: &Base, rm: &Rm) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        let durmiendo = self.dormido.is_some();
        let mut adios = Datos::nuevos(8);
        if durmiendo {
            adios.p8(0, 1);
            adios.p32(4, 3);
        }
        if !rm.muerto() {
            let r = rm.rpc.borrow_mut().pedir(b, funcion::DESPEDIR, &adios.0, 0);
            if let Err(f) = r {
                fallos.push(f.en("despedir al RM"));
            }
        }
        if b.ausente() {
            return fallos;
        }
        if b.chip.con_fsp() {
            if let Err(f) = espera::exigir("que el RISC-V del GSP se detenga", 4_000_000, || GSP.riscv_detenido(b)) {
                fallos.push(f);
            }
        } else {
            if let Err(f) = espera::bits("que el GSP se despida", 2_000_000, u32::MAX, 0x8000_0000, || GSP.leer(b, 0x40)) {
                fallos.push(f);
            }
            let dato = self.dormido.as_ref().map_or(0xff | 0xff << 32, |d| d.meta.bus());
            if let Err(f) = self.quitar_region(b, dato) {
                fallos.push(f);
            }
        }
        // Nada de lo que se hablaba con el RM anterior sirve para el que sigue.
        rm.rpc.borrow_mut().muerto = Some(String::from("está descargado"));
        fallos
    }

    fn quitar_region(&self, b: &Base, dato: u64) -> Result<(), Fallo> {
        let Camino::Booter { descargar, .. } = &self.camino else {
            return Ok(());
        };
        GSP.reiniciar(b)?;
        let sb = self.fwsec(b, false);
        if Arranque::region_protegida(b) {
            SEC2.correr(b, descargar, Some(dato))?;
            if Arranque::region_protegida(b) {
                return Err(Fallo::protocolo(format!("la región protegida sigue puesta ({:#x})", b.r.leer32(WPR2_ALTO))));
            }
        }
        sb
    }

    /// Cuánto escribió el GSP en cada uno de sus registros: dice hasta dónde
    /// llegó. El texto solo lo descifra NVIDIA.
    fn registro(&self) -> String {
        let mut s = String::new();
        for (nombre, r) in ["init", "intr", "rm"].into_iter().zip(&self.registros) {
            s.push_str(&format!("; registro {}: {} palabras", nombre, r.leer64(0)));
        }
        s
    }

    pub fn describir(&self) -> String {
        format!(
            "firmware {} de {:#x} bytes, cargador {:#x}; región protegida {:#x}..{:#x}, montón de {} MiB{}",
            crate::chip::VERSION,
            self.imagen.largo(),
            self.version_cargador,
            self.plano.protegida,
            self.plano.fin,
            self.plano.monton_largo / MB,
            self.registro()
        )
    }
}

/// Espera a que el arranque por el FSP suelte los registros del GSP.
fn esperar_apertura(b: &Base, argumentos: u64) -> Result<(), Fallo> {
    let mut buzones = (0, 0);
    let mut error = false;
    let abierto = espera::hasta(4_000_000, || {
        buzones = GSP.buzones(b);
        if buzones.0 & 0xffff_ff00 == 0xbadf_4100 {
            return false;
        }
        let dato = u64::from(buzones.1) << 32 | u64::from(buzones.0);
        error = buzones.0 != 0 && dato != argumentos;
        error || GSP.leer(b, 0xf4) & 0x2000 == 0
    });
    if !abierto {
        return Err(Fallo::plazo(&format!("que el FMC arranque al GSP (buzones {:#x} {:#x})", buzones.0, buzones.1)));
    }
    if error || buzones.0 != 0 {
        return Err(Fallo::nuevo(Causa::Rechazado, format!("el FMC no arrancó al GSP: {:#x} {:#x}", buzones.0, buzones.1)));
    }
    Ok(())
}

/// El aviso de mensajes nuevos queda habilitado en el propio Falcon.
pub fn habilitar_aviso(b: &Base) {
    GSP.escribir(b, 0x04, 0x40);
}

/// Reconoce la interrupción del GSP. `Some` con bits si trae algo más que mensajes.
pub fn atender_gsp(b: &Base) -> (bool, u32) {
    let (mascara, destino) = if b.chip.falcon_nuevo() { (0x1528, 0x152c) } else { (0x12b4, 0x12b8) };
    let estado = GSP.leer(b, 8) & GSP.leer(b, mascara) & GSP.leer(b, destino);
    if estado == 0 {
        return (false, 0);
    }
    if estado & 0x40 != 0 {
        GSP.escribir(b, 4, 0x40);
    }
    let otros = estado & !0x40;
    if otros != 0 {
        GSP.escribir(b, 0x14, otros);
        GSP.escribir(b, 4, otros);
    }
    falcon::repetir_aviso(b);
    (estado & 0x40 != 0, otros)
}
