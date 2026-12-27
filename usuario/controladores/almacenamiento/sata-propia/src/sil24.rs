//! Silicon Image 3124, 3132 y 3131: cada puerto toma un bloque de orden (PRB)
//! con el FIS y la lista de memoria, y avisa en su registro de estado.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, RegistrosAta, Sentido};
use controlador::pci::dma::{self, Coherente};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Con, Fallo};
use disco_ata::sata::{self, Scr};
use disco_ata::{Chip, Clase, Final, MAX_TRANSFERENCIA, Protocolo, Tarea, estado, fallo_ata};

mod hreg {
    pub const CONTROL: usize = 0x40;
    pub const FLASH: usize = 0x70;
}

mod preg {
    pub const PASO: usize = 0x2000;
    pub const LRAM_FIS: usize = 0x08;
    pub const LRAM_RECIBIDOS: usize = 0x04;
    pub const ESTADO: usize = 0x1000;
    pub const BORRAR: usize = 0x1004;
    pub const AVISOS: usize = 0x1008;
    pub const AVISOS_APAGAR: usize = 0x1014;
    pub const ERROR_ORDEN: usize = 0x1024;
    pub const CUENTA_DECODE: usize = 0x1040;
    pub const UMBRAL_DECODE: usize = 0x1042;
    pub const CUENTA_CRC: usize = 0x1044;
    pub const UMBRAL_CRC: usize = 0x1046;
    pub const CUENTA_HSHK: usize = 0x1048;
    pub const UMBRAL_HSHK: usize = 0x104a;
    pub const FISICA: usize = 0x1050;
    pub const ACTIVAR: usize = 0x1c00;
    pub const SCONTROL: usize = 0x1f00;
    pub const SSTATUS: usize = 0x1f04;
    pub const SERROR: usize = 0x1f08;
}

mod cs {
    pub const REINICIAR_PUERTO: u32 = 1;
    pub const REINICIAR_APARATO: u32 = 2;
    pub const INICIAR: u32 = 4;
    pub const IRQ_WOC: u32 = 8;
    pub const CDB16: u32 = 0x20;
    pub const DIRECCION32: u32 = 0x400;
    pub const PMP: u32 = 0x2000 | 0x40;
    pub const LISTO: u32 = 1 << 31;
}

mod aviso {
    pub const FIN: u32 = 1;
    pub const ERROR: u32 = 2;
    /// PHYRDY cambió o cambió el aparato.
    pub const ENCHUFE: u32 = 0x10 | 0x80;
}

// Bits de control del PRB.
const PRB_PROTOCOLO: u16 = 1;
const PRB_PAQUETE_LEE: u16 = 0x10;
const PRB_PAQUETE_ESCRIBE: u16 = 0x20;
const PRB_SRST: u16 = 0x80;
/// La última entrada de la lista de memoria.
const SGE_FIN: u32 = 1 << 31;

struct PuertoSil {
    base: usize,
    /// PRB (32 bytes), CDB de ATAPI (16) y la lista de memoria.
    prb: Coherente,
    datos: Coherente,
    habia: bool,
}

pub struct Sil24 {
    aparato: Aparato,
    global: Registros,
    puertos_reg: Registros,
    puertos: Vec<PuertoSil>,
    id: u16,
}

struct ScrSil<'a>(&'a Registros, usize);

impl Scr for ScrSil<'_> {
    fn estado(&self) -> u32 {
        self.0.leer32(self.1 + preg::SSTATUS)
    }
    fn control(&self, valor: u32) {
        self.0.escribir32(self.1 + preg::SCONTROL, valor);
    }
    fn borrar_errores(&self) {
        self.0.escribir32(self.1 + preg::SERROR, 0xffff_ffff);
    }
}

impl Sil24 {
    pub fn nuevo(aparato: Aparato, id: u16) -> Result<Sil24, Fallo> {
        let cuantos = match id {
            0x3124 => 4,
            0x3132 | 0x0242 | 0x0244 => 2,
            _ => 1,
        };
        let global = Registros::bar(&aparato, 0, 0x80)?;
        let puertos_reg = Registros::bar(&aparato, 2, cuantos * preg::PASO)?;
        let dma = Dma::nuevo(&aparato, 64)?;
        let mut puertos = Vec::new();
        for n in 0..cuantos {
            puertos.push(PuertoSil { base: n * preg::PASO, prb: dma.coherente(4096)?, datos: dma.coherente(MAX_TRANSFERENCIA)?, habia: false });
        }
        let s = Sil24 { aparato, global, puertos_reg, puertos, id };
        s.iniciar()?;
        s.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        Ok(s)
    }

    fn iniciar(&self) -> Result<(), Fallo> {
        self.global.escribir32(hreg::FLASH, 0);
        self.global.escribir32(hreg::CONTROL, 0);
        for p in &self.puertos {
            let (r, b) = (&self.puertos_reg, p.base);
            r.escribir32(b + preg::FISICA, 0x20c);
            if r.leer32(b + preg::ESTADO) & cs::REINICIAR_PUERTO != 0 {
                r.escribir32(b + preg::BORRAR, cs::REINICIAR_PUERTO);
                espera::bits("sil24: salir del reinicio del puerto", 100_000, cs::REINICIAR_PUERTO, 0, || r.leer32(b + preg::ESTADO))?;
            }
            self.configurar(b);
        }
        Ok(())
    }

    fn configurar(&self, b: usize) {
        let r = &self.puertos_reg;
        // El aviso de fin al escribir es para el 3124 en PCI-X.
        r.escribir32(b + if self.id == 0x3124 { preg::ESTADO } else { preg::BORRAR }, cs::IRQ_WOC);
        for (umbral, cuenta) in [(preg::UMBRAL_DECODE, preg::CUENTA_DECODE), (preg::UMBRAL_CRC, preg::CUENTA_CRC), (preg::UMBRAL_HSHK, preg::CUENTA_HSHK)] {
            r.escribir16(b + umbral, 0x8000);
            r.escribir16(b + cuenta, 0);
        }
        r.escribir32(b + preg::BORRAR, cs::DIRECCION32 | cs::PMP);
        r.escribir32(b + preg::AVISOS_APAGAR, 0xffff_ffff);
    }

    /// Deja el puerto listo para otra orden; si no vuelve, lo reinicia entero.
    fn reponer_puerto(&self, b: usize) -> Result<(), Fallo> {
        let r = &self.puertos_reg;
        r.escribir32(b + preg::ESTADO, cs::INICIAR);
        let listo = || r.leer32(b + preg::ESTADO) & (cs::INICIAR | cs::LISTO) == cs::LISTO;
        if espera::hasta(100_000, listo) {
            return Ok(());
        }
        r.escribir32(b + preg::ESTADO, cs::REINICIAR_PUERTO);
        espera::pausa_ms(10);
        r.escribir32(b + preg::BORRAR, cs::REINICIAR_PUERTO);
        let volvio = espera::hasta(5_000_000, || r.leer32(b + preg::ESTADO) & cs::LISTO != 0);
        self.configurar(b);
        if volvio { Ok(()) } else { Err(Fallo::plazo(&format!("sil24: el puerto no vuelve, estado {:#010x}", r.leer32(b + preg::ESTADO)))) }
    }

    fn lram_fis(&self, b: usize) -> RegistrosAta {
        let mut fis = [0u8; 20];
        for (i, trozo) in fis.chunks_mut(4).enumerate() {
            let v = self.puertos_reg.leer32(b + preg::LRAM_FIS + 4 * i).to_le_bytes();
            trozo.copy_from_slice(&v);
        }
        ata::mas::registros_de(&fis)
    }

    /// Arma el PRB y lo ejecuta. `lista` es donde empieza la lista de memoria.
    #[allow(clippy::too_many_arguments)]
    fn ejecutar(&self, puerto: usize, control: u16, protocolo: u16, fis: &[u8; 20], cdb: Option<&[u8]>, largo: usize, plazo_ms: u32) -> Result<(), FalloOrden> {
        let Some(p) = self.puertos.get(puerto) else { return Err(Fallo::ausente("el puerto").into()) };
        let (b, lista) = (p.base, if cdb.is_some() { 48 } else { 32 });
        p.prb.poner_cero(0, 64);
        p.prb.escribir::<u16>(0, control);
        p.prb.escribir::<u16>(2, protocolo);
        p.prb.copiar_a(8, fis);
        if let Some(cdb) = cdb {
            p.prb.copiar_a(32, cdb);
        }
        if largo > 0 {
            p.prb.escribir::<u64>(lista, p.datos.bus());
            p.prb.escribir::<u32>(lista + 8, largo as u32);
            p.prb.escribir::<u32>(lista + 12, SGE_FIN);
        }
        dma::publicar();
        let bus = p.prb.bus();
        let r = &self.puertos_reg;
        r.escribir32(b + preg::ACTIVAR, bus as u32);
        r.escribir32(b + preg::ACTIVAR + 4, (bus >> 32) as u32);
        let mascara = (aviso::FIN | aviso::ERROR) << 16;
        let acabo = espera::hasta(u64::from(plazo_ms) * 1000, || r.leer32(b + preg::AVISOS) & mascara != 0);
        let v = r.leer32(b + preg::AVISOS);
        r.escribir32(b + preg::AVISOS, v & mascara);
        dma::recoger();
        if acabo && v >> 16 & aviso::ERROR == 0 {
            return Ok(());
        }
        let codigo = r.leer32(b + preg::ERROR_ORDEN);
        let regs = self.lram_fis(b);
        let repuesto = self.reponer_puerto(b);
        if !acabo {
            return Err(FalloOrden::nuevo(ClaseFallo::Plazo, format!("sil24: avisos {:#010x} tras {} ms ({:?})", v, plazo_ms, repuesto.err())));
        }
        // 1 y 2: el aparato contestó con error.
        if codigo == 1 || codigo == 2 {
            return Err(fallo_ata("orden", regs));
        }
        let clase = if matches!(codigo, 3..=8 | 32..=35) { ClaseFallo::Enlace } else { ClaseFallo::Aparato };
        Err(FalloOrden::nuevo(clase, format!("sil24: error de orden {} (avisos {:#010x})", codigo, v)))
    }
}

impl Chip for Sil24 {
    fn puertos(&self) -> usize {
        self.puertos.len()
    }

    fn detectar(&mut self, puerto: usize) -> Result<Clase, Fallo> {
        let Some(b) = self.puertos.get(puerto).map(|p| p.base) else { return Ok(Clase::Nada) };
        self.reponer_puerto(b)?;
        let r = &self.puertos_reg;
        // El reinicio del aparato del propio chip hace el COMRESET.
        r.escribir32(b + preg::ESTADO, cs::REINICIAR_APARATO);
        let salio = espera::hasta(5_000_000, || r.leer32(b + preg::ESTADO) & cs::REINICIAR_APARATO == 0);
        let hay = espera::hasta(200_000, || sata::presente(&ScrSil(r, b)));
        ScrSil(r, b).borrar_errores();
        r.escribir32(b + preg::AVISOS, 0xffff_ffff);
        self.puertos[puerto].habia = hay;
        if !hay {
            return Ok(Clase::Nada);
        }
        if !salio {
            self.reponer_puerto(b)?;
        }
        self.reponer_puerto(b)?;
        self.ejecutar(puerto, PRB_SRST, 0, &[0; 20], None, 0, 10_000).map_err(|f| Fallo::protocolo(f.texto))?;
        let regs = self.lram_fis(b);
        Ok(Clase::de_firma(regs.cuenta as u8, regs.lba as u32))
    }

    fn orden(&mut self, puerto: usize, t: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        if datos.len() > MAX_TRANSFERENCIA {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "más de 128 KiB en una orden"));
        }
        let (control, protocolo) = match t.protocolo {
            Protocolo::SinDatos => (0, 0),
            p => (PRB_PROTOCOLO, if p.escribe() { 1u16 << 4 } else { 1 << 3 }),
        };
        if t.protocolo.escribe() && let Some(p) = self.puertos.get(puerto) {
            p.datos.copiar_a(0, datos);
        }
        let largo = if t.protocolo == Protocolo::SinDatos { 0 } else { datos.len() };
        let fis = ata::mas::fis_de(&t.r, t.extendida);
        self.ejecutar(puerto, control, protocolo, &fis, None, largo, t.plazo_ms)?;
        let Some(p) = self.puertos.get(puerto) else { return Err(Fallo::ausente("el puerto").into()) };
        if largo > 0 && !t.protocolo.escribe() {
            p.datos.copiar_de(0, datos);
        }
        let mut regs = self.lram_fis(p.base);
        // Sin ranura de respuesta en las órdenes PIO, el estado se da por bueno.
        if regs.orden & (estado::ERR | estado::DF) != 0 && t.protocolo == Protocolo::SinDatos {
            return Err(fallo_ata("orden", regs));
        }
        regs.orden &= !(estado::ERR | estado::DF);
        Ok(regs)
    }

    fn paquete(&mut self, puerto: usize, cdb: &[u8], sentido: Sentido, datos: &mut [u8], con_dma: bool, plazo_ms: u32) -> Result<Final, FalloOrden> {
        if datos.len() > MAX_TRANSFERENCIA || cdb.len() > 16 {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "orden de paquete demasiado grande"));
        }
        let Some(p) = self.puertos.get(puerto) else { return Err(Fallo::ausente("el puerto").into()) };
        let b = p.base;
        self.puertos_reg.escribir32(b + if cdb.len() == 16 { preg::ESTADO } else { preg::BORRAR }, cs::CDB16);
        let control = match sentido {
            Sentido::Ninguno => 0,
            Sentido::DelAparato => PRB_PAQUETE_LEE,
            Sentido::AlAparato => {
                p.datos.copiar_a(0, datos);
                PRB_PAQUETE_ESCRIBE
            }
        };
        // Con DMA va el bit 0 de características; en PIO, el tope de bytes por DRQ.
        let r = RegistrosAta {
            orden: ata::mas::orden::PAQUETE,
            caracteristicas: u16::from(con_dma),
            lba: if con_dma { 0 } else { 0x20_0000 },
            ..RegistrosAta::default()
        };
        let largo = if sentido == Sentido::Ninguno { 0 } else { datos.len() };
        let mut paquete = [0u8; 16];
        for (d, o) in paquete.iter_mut().zip(cdb) {
            *d = *o;
        }
        match self.ejecutar(puerto, control, 0, &ata::mas::fis_de(&r, false), Some(&paquete), largo, plazo_ms.max(5000)) {
            Ok(()) => {
                let recibidos = self.puertos_reg.leer32(b + preg::LRAM_RECIBIDOS) as usize;
                let movidos = if sentido == Sentido::DelAparato { recibidos.min(largo) } else { largo };
                if sentido == Sentido::DelAparato && let Some(p) = self.puertos.get(puerto) {
                    p.datos.copiar_de(0, &mut datos[..movidos]);
                }
                Ok(Final { estado: estado::DRDY, error: 0, movidos })
            }
            // El error del aparato se le pregunta después con REQUEST SENSE.
            Err(f) => match f.respuesta {
                Some(controlador::familias::almacenamiento::RespuestaCruda::Ata(r)) => {
                    Ok(Final { estado: r.orden | estado::ERR, error: r.caracteristicas as u8, movidos: 0 })
                }
                _ => Err(f),
            },
        }
    }

    fn preparar(&mut self, puerto: usize, identificacion: &[u8], _clase: Clase) -> Vec<String> {
        let mut notas = Vec::new();
        for codigo in sata::modos(identificacion, 6) {
            if let Err(f) = self.orden(puerto, &sata::tarea_modo(codigo), &mut []) {
                notas.push(format!("modo {:#04x} no aceptado: {}", codigo, f));
            }
        }
        notas
    }

    fn usa_dma(&self, _puerto: usize) -> bool {
        true
    }

    fn cambios(&mut self) -> Vec<usize> {
        let mut cambiados = Vec::new();
        for (i, p) in self.puertos.iter().enumerate() {
            let v = self.puertos_reg.leer32(p.base + preg::AVISOS);
            let toco = v >> 16 & aviso::ENCHUFE != 0;
            if toco {
                self.puertos_reg.escribir32(p.base + preg::AVISOS, aviso::ENCHUFE << 16);
            }
            if toco || sata::presente(&ScrSil(&self.puertos_reg, p.base)) != p.habia {
                cambiados.push(i);
            }
        }
        cambiados
    }

    fn enchufable(&self, _puerto: usize) -> bool {
        true
    }

    fn velocidad(&self, puerto: usize) -> u32 {
        self.puertos.get(puerto).map_or(0, |p| sata::velocidad(self.puertos_reg.leer32(p.base + preg::SSTATUS)))
    }

    fn ausente(&self) -> bool {
        Capacidades::de(&self.aparato).leer16(0).is_ok_and(|v| v == 0xffff)
    }

    fn describir(&self) -> String {
        format!("Silicon Image {:04x}, {} puertos", self.id, self.puertos.len())
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        self.iniciar()?;
        Ok(true)
    }
}
