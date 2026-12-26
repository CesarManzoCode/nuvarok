//! SMBus de los chipsets Intel (i801), de ICH en adelante: protocolo completo,
//! bloques byte a byte y lectura y escritura de bloque I²C.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use comun_buses::Estado;
use comun_buses::espera::{Plazo, Senal};
use comun_buses::fijo::{Chip, Cosa, ModuloFijo};
use comun_buses::smbus::{Anfitrion, BLOQUE, BusSmbus, Operacion, Proteccion};
use controlador::buses::acpi::PuertosEs;
use controlador::familias::buses::{Buses, ControladorBuses};
use controlador::pci::Capacidades;
use controlador::{Causa, Con, Contexto, Fallo, Regla, espera};

macro_rules! reglas_intel {
    ($($id:literal),* $(,)?) => { &[$(Regla::pci(0x8086, $id)),*] };
}

/// Sin lectura de bloque I²C (antes de ICH5).
const SIN_I2C: [u16; 5] = [0x2413, 0x2423, 0x2443, 0x2483, 0x24c3];
/// Sin PEC por hardware (antes de ICH4).
const SIN_PEC: [u16; 4] = [0x2413, 0x2423, 0x2443, 0x2483];

controlador::modulo! {
    nombre: "ctl-buses-smbus-intel",
    familia: Buses,
    reglas: reglas_intel![
        0x2413, 0x2423, 0x2443, 0x2483, 0x24c3, 0x24d3, 0x25a4, 0x266a, 0x27da, 0x269b, 0x283e, 0x2930,
        0x5032, 0x3a30, 0x3a60, 0x3b30, 0x02a3, 0x06a3, 0x0f12, 0x18df, 0x19df, 0x1bc9, 0x1c22, 0x1d22,
        0x1d70, 0x1d71, 0x1d72, 0x1e22, 0x1f3c, 0x2292, 0x2330, 0x23b0, 0x31d4, 0x34a3, 0x38a3, 0x43a3,
        0x4b23, 0x4d22, 0x4da3, 0x51a3, 0x54a3, 0x5796, 0x5827, 0x5ad4, 0x6e23, 0x7722, 0x7a23, 0x7aa3,
        0x7e22, 0x7f23, 0x8c22, 0x8ca2, 0x8d22, 0x8d7d, 0x8d7e, 0x8d7f, 0x9c22, 0x9ca2, 0x9d23, 0x9da3,
        0xa0a3, 0xa123, 0xa1a3, 0xa223, 0xa2a3, 0xa323, 0xa3a3, 0xae22, 0xe322, 0xe422,
    ],
    firmware: &[],
    iniciar: iniciar,
}

const ESTADO: u16 = 0;
const CONTROL: u16 = 2;
const COMANDO: u16 = 3;
const DIRECCION: u16 = 4;
const DATO0: u16 = 5;
const DATO1: u16 = 6;
const BLOQUE_DATO: u16 = 7;
const AUXILIAR: u16 = 13;

const OCUPADO: u8 = 1;
const TERMINADO: u8 = 1 << 1;
const ERROR_APARATO: u8 = 1 << 2;
const ERROR_BUS: u8 = 1 << 3;
const FALLIDO: u8 = 1 << 4;
const EN_USO: u8 = 1 << 6;
const BYTE_LISTO: u8 = 1 << 7;
/// Las banderas que se borran (no la de uso).
const BANDERAS: u8 = TERMINADO | ERROR_APARATO | ERROR_BUS | FALLIDO | BYTE_LISTO;

const CON_IRQ: u8 = 1;
const MATAR: u8 = 1 << 1;
const RAPIDA: u8 = 0 << 2;
const BYTE: u8 = 1 << 2;
const BYTE_CON_DATO: u8 = 2 << 2;
const PALABRA: u8 = 3 << 2;
const BLOQUE_SMBUS: u8 = 5 << 2;
const BLOQUE_I2C: u8 = 6 << 2;
const ULTIMO: u8 = 1 << 5;
const ARRANCAR: u8 = 1 << 6;
/// En `AUXILIAR`: PEC por hardware y búfer de 32 bytes.
const AUX_PEC: u8 = 1;
const AUX_BUFER: u8 = 2;
/// En `ESTADO_AUXILIAR`: el PEC recibido no cuadra.
const ESTADO_AUXILIAR: u16 = 12;
const PEC_MAL: u8 = 1;

/// En el espacio de configuración.
const CFG: u32 = 0x40;
const CFG_HABILITADO: u8 = 1;
const CFG_SMI: u8 = 1 << 1;
const CFG_I2C: u8 = 1 << 2;
const CFG_SPD_PROTEGIDO: u8 = 1 << 4;

struct I801 {
    puertos: Box<dyn PuertosEs>,
    aparato: Arc<Aparato>,
    senal: Senal,
    lee_i2c: bool,
    tiene_pec: bool,
    cfg: u8,
}

impl I801 {
    fn leer(&self, r: u16) -> Result<u8, Fallo> {
        self.puertos.leer8(r)
    }

    fn escribir(&self, r: u16, v: u8) -> Result<(), Fallo> {
        self.puertos.escribir8(r, v)
    }

    /// El semáforo que comparte con el ACPI y el modo de gestión.
    fn tomar(&self) -> Result<(), Fallo> {
        let libre = espera::hasta(50_000, || self.leer(ESTADO).is_ok_and(|e| e & EN_USO == 0));
        if !libre {
            return Err(Fallo::nuevo(Causa::Lleno, "el SMBus lo tiene el firmware (INUSE_STS)"));
        }
        let estado = self.leer(ESTADO)?;
        if estado & OCUPADO != 0 {
            self.soltar_semaforo()?;
            return Err(Fallo::nuevo(Causa::Lleno, format!("el SMBus está ocupado (HST_STS = {:#04x})", estado)));
        }
        self.escribir(ESTADO, estado & BANDERAS)
    }

    fn soltar_semaforo(&self) -> Result<(), Fallo> {
        self.escribir(ESTADO, EN_USO | BANDERAS)
    }

    fn matar(&self) -> Result<(), Fallo> {
        self.escribir(CONTROL, MATAR)?;
        espera::pausa_ms(2);
        self.escribir(CONTROL, 0)?;
        self.escribir(ESTADO, BANDERAS)
    }

    fn arrancar(&self, orden: u8) -> Result<(), Fallo> {
        let irq = if self.senal.hay_interrupcion() { CON_IRQ } else { 0 };
        self.escribir(CONTROL, orden | irq | ARRANCAR)
    }

    /// Espera a que aparezca alguno de los bits de `quiero` o un error.
    fn esperar(&self, quiero: u8, plazo: &Plazo) -> Result<(), Fallo> {
        loop {
            let e = self.leer(ESTADO)?;
            if e == 0xff {
                return Err(Fallo::ausente("el SMBus"));
            }
            if e & (ERROR_APARATO | ERROR_BUS | FALLIDO) != 0 {
                return Err(if e & ERROR_APARATO != 0 {
                    Fallo::nuevo(Causa::Rechazado, format!("nadie contestó (HST_STS = {:#04x})", e))
                } else if e & ERROR_BUS != 0 {
                    Fallo::nuevo(Causa::Lleno, format!("se perdió el arbitraje (HST_STS = {:#04x})", e))
                } else {
                    Fallo::protocolo(format!("la transacción falló (HST_STS = {:#04x})", e))
                });
            }
            if e & quiero != 0 && (quiero == BYTE_LISTO || e & OCUPADO == 0) {
                self.senal.confirmar();
                return Ok(());
            }
            if plazo.vencido() {
                self.matar()?;
                return Err(Fallo::plazo(&format!("el SMBus (HST_STS = {:#04x})", e)));
            }
            self.senal.esperar(plazo);
        }
    }

    fn pec_hardware(&self, si: bool) -> Result<(), Fallo> {
        if !self.tiene_pec {
            return Ok(());
        }
        let v = self.leer(AUXILIAR)?;
        self.escribir(AUXILIAR, if si { v | AUX_PEC } else { v & !AUX_PEC })
    }

    fn preparar(&self, direccion: u8, leer: bool, comando: u8) -> Result<(), Fallo> {
        self.escribir(DIRECCION, direccion << 1 | u8::from(leer))?;
        self.escribir(COMANDO, comando)
    }

    fn simple(&self, orden: u8, plazo: &Plazo) -> Result<(), Fallo> {
        self.arrancar(orden)?;
        self.esperar(TERMINADO, plazo)
    }

    /// Un bloque byte a byte. `largo` es `None` en la lectura de un bloque de
    /// SMBus, cuya cuenta la dice el aparato.
    fn bloque(&self, orden: u8, datos: Option<&[u8]>, largo: Option<usize>, leido: &mut Vec<u8>, plazo: &Plazo) -> Result<(), Fallo> {
        let auxiliar = self.leer(AUXILIAR)?;
        // El PEC lo puso o lo quitó quien pidió la operación.
        self.escribir(AUXILIAR, auxiliar & !AUX_BUFER)?;
        let mut total = match datos {
            Some(d) => d.len(),
            None => largo.unwrap_or(0),
        };
        if let Some(d) = datos {
            self.escribir(DATO0, d.len() as u8)?;
            self.escribir(BLOQUE_DATO, d.first().copied().unwrap_or(0))?;
        }
        let leyendo = datos.is_none();
        let ultimo = |n: usize, total: usize| if leyendo && total != 0 && n + 1 >= total { ULTIMO } else { 0 };
        self.arrancar(orden | ultimo(0, total))?;
        let mut n = 0;
        loop {
            self.esperar(BYTE_LISTO, plazo)?;
            if leyendo {
                if total == 0 {
                    total = usize::from(self.leer(DATO0)?);
                    if total == 0 || total > BLOQUE {
                        self.matar()?;
                        return Err(Fallo::protocolo(format!("el aparato anuncia un bloque de {} bytes", total)));
                    }
                }
                leido.push(self.leer(BLOQUE_DATO)?);
                if n + 2 == total {
                    self.escribir(CONTROL, orden | ULTIMO)?;
                }
            } else if let Some(siguiente) = datos.and_then(|d| d.get(n + 1)) {
                self.escribir(BLOQUE_DATO, *siguiente)?;
            }
            self.escribir(ESTADO, BYTE_LISTO)?;
            n += 1;
            if n >= total {
                break;
            }
        }
        self.esperar(TERMINADO, plazo)
    }

    fn hacer(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo: &Plazo) -> Result<(), Fallo> {
        match operacion {
            Operacion::Rapida => {
                self.preparar(direccion, false, 0)?;
                self.simple(RAPIDA, plazo)
            }
            Operacion::EnviarByte(b) => {
                self.preparar(direccion, false, *b)?;
                self.simple(BYTE, plazo)
            }
            Operacion::RecibirByte => {
                self.preparar(direccion, true, 0)?;
                self.simple(BYTE, plazo)?;
                leido.push(self.leer(DATO0)?);
                Ok(())
            }
            Operacion::EscribirByte(c, v) => {
                self.preparar(direccion, false, *c)?;
                self.escribir(DATO0, *v)?;
                self.simple(BYTE_CON_DATO, plazo)
            }
            Operacion::LeerByte(c) => {
                self.preparar(direccion, true, *c)?;
                self.simple(BYTE_CON_DATO, plazo)?;
                leido.push(self.leer(DATO0)?);
                Ok(())
            }
            Operacion::EscribirPalabra(c, v) => {
                self.preparar(direccion, false, *c)?;
                let [bajo, alto] = v.to_le_bytes();
                self.escribir(DATO0, bajo)?;
                self.escribir(DATO1, alto)?;
                self.simple(PALABRA, plazo)
            }
            Operacion::LeerPalabra(c) => {
                self.preparar(direccion, true, *c)?;
                self.simple(PALABRA, plazo)?;
                leido.push(self.leer(DATO0)?);
                leido.push(self.leer(DATO1)?);
                Ok(())
            }
            Operacion::EscribirBloque(c, d) => {
                self.preparar(direccion, false, *c)?;
                self.bloque(BLOQUE_SMBUS, Some(d), None, leido, plazo)
            }
            Operacion::LeerBloque(c) => {
                self.preparar(direccion, true, *c)?;
                self.bloque(BLOQUE_SMBUS, None, None, leido, plazo)
            }
            Operacion::EscribirI2c(c, d) => {
                // Con I2C_EN el bloque sale sin la cuenta.
                self.aparato.config_escribir(CFG, 1, u64::from(self.cfg | CFG_I2C)).con("SMBHSTCFG")?;
                let r = self
                    .preparar(direccion, false, *c)
                    .and_then(|()| self.bloque(BLOQUE_SMBUS, Some(d), None, leido, plazo));
                self.aparato.config_escribir(CFG, 1, u64::from(self.cfg)).con("SMBHSTCFG")?;
                r
            }
            Operacion::LeerI2c(c, n) => {
                // La dirección va como escritura y el comando en DATA1; con el
                // SPD protegido el chipset exige el bit de lectura.
                let leer = self.cfg & CFG_SPD_PROTEGIDO != 0;
                self.escribir(DIRECCION, direccion << 1 | u8::from(leer))?;
                self.escribir(DATO1, *c)?;
                self.bloque(BLOQUE_I2C, None, Some(*n), leido, plazo)
            }
        }
    }
}

impl Anfitrion for I801 {
    fn ejecutar(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        let plazo = Plazo::ms(plazo_ms);
        self.tomar()?;
        let r = self.pec_hardware(false).and_then(|()| self.hacer(direccion, operacion, leido, &plazo));
        self.senal.confirmar();
        let soltado = self.soltar_semaforo();
        r.and(soltado)
    }

    fn ejecutar_con_pec(&mut self, direccion: u8, operacion: &Operacion, leido: &mut Vec<u8>, plazo_ms: u32) -> Result<(), Fallo> {
        if !self.tiene_pec {
            return Err(Fallo::no_soportado("PEC por hardware en este chipset (desde ICH4)"));
        }
        if matches!(operacion, Operacion::Rapida | Operacion::EscribirI2c(..) | Operacion::LeerI2c(..)) {
            return Err(Fallo::no_soportado("PEC en esa operación de SMBus"));
        }
        let plazo = Plazo::ms(plazo_ms);
        self.tomar()?;
        let r = self.pec_hardware(true).and_then(|()| self.hacer(direccion, operacion, leido, &plazo));
        self.senal.confirmar();
        let comprobado = self.leer(ESTADO_AUXILIAR).and_then(|e| {
            if e & PEC_MAL == 0 {
                return Ok(());
            }
            self.escribir(ESTADO_AUXILIAR, PEC_MAL)?;
            Err(Fallo::protocolo("el PEC de la transacción no cuadra"))
        });
        // El firmware no espera encontrarlo puesto.
        let quitado = self.pec_hardware(false);
        let soltado = self.soltar_semaforo();
        comprobado.and(r).and(quitado).and(soltado)
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.matar()?;
        self.soltar_semaforo()
    }

    fn hace_i2c(&self) -> bool {
        self.lee_i2c
    }
}

struct Modulo {
    bus: Arc<BusSmbus<I801>>,
}

impl Chip for Modulo {
    fn describir(&self) -> String {
        let a = self.bus.anfitrion.tomar();
        format!(
            "Intel i801 SMBus: SMBHSTCFG = {:#04x}, {}, {}",
            a.cfg,
            if a.senal.hay_interrupcion() { "con interrupción" } else { "por sondeo" },
            if a.cfg & CFG_SPD_PROTEGIDO != 0 { "SPD protegido por el chipset" } else { "SPD sin protección del chipset" }
        )
    }

    fn suspender(&mut self) -> Vec<String> {
        let _en_curso = self.bus.anfitrion.tomar();
        alloc::vec![String::from("SMBus sin transacciones en curso")]
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        let a = self.bus.anfitrion.tomar();
        Capacidades::de(&a.aparato).despertar()?;
        a.aparato.config_escribir(CFG, 1, u64::from(a.cfg)).con("SMBHSTCFG")?;
        Ok(alloc::vec![String::from("configuración del SMBus repuesta")])
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.bus.anfitrion.tomar().recuperar()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, identidad, nombre, .. } = contexto;
    let aparato = Arc::new(aparato.pci()?);
    let id = identidad.valores[controlador::reglas::campo::pci::APARATO] as u16;
    let estado = Arc::new(Estado::default());
    Capacidades::de(&aparato).despertar()?;
    let puertos = comun_buses::puertos::de_bar(&aparato, 4, 16)?;
    let mut cfg = aparato.config_leer(CFG, 1).con("SMBHSTCFG")? as u8;
    if cfg & CFG_HABILITADO == 0 {
        estado.anotar("el firmware lo dejó apagado: se enciende");
    }
    // Sin modo I²C salvo en la escritura de bloque, que lo pone y lo quita.
    cfg = cfg & !CFG_I2C | CFG_HABILITADO;
    aparato.config_escribir(CFG, 1, u64::from(cfg)).con("SMBHSTCFG")?;
    let irq = if cfg & CFG_SMI != 0 {
        estado.anotar("sus interrupciones van al modo de gestión: se sondea");
        None
    } else {
        match aparato.interrupcion(ModoInterrupcion::Linea, 0) {
            Ok(irq) => Some(irq),
            Err(e) => {
                estado.anotar(format!("sin interrupción, se sondea: {}", e.nombre()));
                None
            }
        }
    };
    let anfitrion = I801 { puertos, aparato, senal: Senal::nueva(irq), lee_i2c: !SIN_I2C.contains(&id), tiene_pec: !SIN_PEC.contains(&id), cfg };
    let bus = Arc::new(BusSmbus::nuevo(nombre, Proteccion::Memorias, anfitrion, estado.clone()));
    let buses = alloc::vec![(String::from("0"), Cosa::I2c(bus.clone()))];
    Ok(Box::new(ModuloFijo::nuevo(Modulo { bus }, buses, estado)))
}
