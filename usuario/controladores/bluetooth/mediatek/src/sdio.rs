//! Por SDIO MediaTek no usa la interfaz estándar de Bluetooth: tiene sus
//! registros de 32 bits, un buzón de propiedad y dos colas, con cinco bytes de
//! cabecera (largo, reservado y clase) y relleno hasta el bloque.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use bluetooth_transporte::vigilado::Vigilado;
use bluetooth_transporte::{Adaptador, Enlace, Preparado, reiniciar_y_leer_version};
use controlador::buses::sdio::AparatoSdio;
use controlador::familias::bluetooth::{
    Capacidades, ControladorBluetooth, ErrorEnvio, Novedades, PaqueteHci, TipoHci, Transporte,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, Firmware, espera};

use crate::wmt::{self, Canal};

const AVISO_IRQ: u32 = 1;

/// Registros.
const CHLPCR: u32 = 0x04;
const CSDIOCSR: u32 = 0x08;
const CHCR: u32 = 0x0c;
const CHISR: u32 = 0x10;
const CHIER: u32 = 0x14;
const CTDR: u32 = 0x18;
const CRDR: u32 = 0x1c;
const CRPLR: u32 = 0x24;
const CSICR: u32 = 0xc0;
const PH2DSM0R: u32 = 0xc4;
const PD2HRM0R: u32 = 0xdc;

/// CHLPCR: al escribir pide, al leer el bit 8 dice que el equipo es el dueño.
const HABILITAR_IRQ: u32 = 1 << 0;
const APAGAR_IRQ: u32 = 1 << 1;
const CEDER: u32 = 1 << 8;
const SOY_DUENO: u32 = 1 << 8;
const TOMAR: u32 = 1 << 9;
const IRQ_EN_BUS: u32 = 1 << 2;
const BORRAR_AL_ESCRIBIR: u32 = 1 << 1;
/// CHIER y CHISR.
const LLEGO: u32 = 1 << 1;
const COLA_VACIA: u32 = 1 << 2;
const DESBORDE: u32 = 1 << 8;
const BUZON: u32 = 1 << 15;

const BLOQUE: usize = 256;
const CABECERA: usize = 5;
/// Paquetes esperando a que la cola del chip se vacíe.
const MAX_COLA: usize = 64;
const VUELTAS: usize = 64;

pub struct MtkSdio {
    tarjeta: Box<dyn AparatoSdio>,
    avisos: Avisos,
    chip: u32,
    salida: VecDeque<Vec<u8>>,
    /// La cola de ida está vacía y admite otro paquete.
    libre: bool,
    llegados: VecDeque<PaqueteHci>,
    averia: Option<String>,
    suspendido: bool,
    ausente: bool,
}

impl MtkSdio {
    fn leer32(&self, registro: u32) -> Result<u32, Fallo> {
        let mut b = [0u8; 4];
        self.tarjeta.leer(registro, &mut b, false)?;
        Ok(u32::from_le_bytes(b))
    }

    fn escribir32(&self, registro: u32, v: u32) -> Result<(), Fallo> {
        self.tarjeta.escribir(registro, &v.to_le_bytes(), false)
    }

    fn esperar_registro(&self, registro: u32, que: &str, listo: impl Fn(u32) -> bool) -> Result<(), Fallo> {
        if espera::hasta(2_000_000, || self.leer32(registro).is_ok_and(&listo)) {
            Ok(())
        } else {
            Err(Fallo::plazo(que))
        }
    }

    /// El equipo toma el mando del chip.
    fn tomar(&self) -> Result<(), Fallo> {
        self.escribir32(CHLPCR, TOMAR)?;
        self.esperar_registro(CHLPCR, "que el chip ceda el mando", |v| v & SOY_DUENO != 0)
    }

    /// Se lo devuelve al firmware para que duerma.
    fn ceder(&self) -> Result<(), Fallo> {
        if self.chip == 0x7961 {
            self.escribir32(CSICR, 1)?;
            self.esperar_registro(PD2HRM0R, "que se borre el buzón", |v| v & 1 == 0)?;
        }
        self.escribir32(CHLPCR, CEDER)?;
        self.esperar_registro(CHLPCR, "que el firmware tome el mando", |v| v & SOY_DUENO == 0)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.tarjeta.habilitar(1000).map_err(|f| f.en("encender la función"))?;
        self.tomar()?;
        self.escribir32(CHLPCR, APAGAR_IRQ)?;
        self.escribir32(CHIER, 0)?;
        self.tarjeta.fijar_bloque(BLOQUE as u16)?;
        let v = self.leer32(CSDIOCSR)?;
        self.escribir32(CSDIOCSR, v | IRQ_EN_BUS)?;
        let v = self.leer32(CHCR)?;
        self.escribir32(CHCR, v | BORRAR_AL_ESCRIBIR)?;
        self.escribir32(CHIER, LLEGO | COLA_VACIA | DESBORDE)?;
        self.escribir32(CHLPCR, HABILITAR_IRQ)?;
        self.libre = true;
        Ok(())
    }

    fn recibir(&mut self, largo: usize) -> Result<(), Fallo> {
        if largo < CABECERA {
            return Err(Fallo::protocolo(format!("el chip anunció un paquete de {largo} bytes")));
        }
        let mut b = vec![0u8; largo];
        self.tarjeta.leer(CRDR, &mut b, true)?;
        let (Some(&[l0, l1, _, _, clase]), Some(cuerpo)) = (b.get(..CABECERA), b.get(CABECERA..)) else {
            return Err(Fallo::protocolo("un paquete sin cabecera"));
        };
        if usize::from(u16::from_le_bytes([l0, l1])) != largo {
            return Err(Fallo::protocolo(format!("la cabecera dice otro largo que los {largo} anunciados")));
        }
        let Some(tipo) = TipoHci::de(clase).filter(|&t| t != TipoHci::Orden) else {
            return Err(Fallo::protocolo(format!("un paquete de clase {clase:#04x}")));
        };
        let Some(datos) = tipo.largo_total(cuerpo).and_then(|n| cuerpo.get(..n)) else {
            return Err(Fallo::protocolo("un paquete HCI cortado"));
        };
        self.llegados.push_back(PaqueteHci { tipo, datos: datos.to_vec() });
        Ok(())
    }

    fn mandar_siguiente(&mut self) -> Result<(), Fallo> {
        if self.libre
            && let Some(trama) = self.salida.pop_front()
        {
            self.libre = false;
            self.tarjeta.escribir(CTDR, &trama, true)?;
        }
        Ok(())
    }

    /// Atiende lo que el chip tenga pendiente.
    fn atender_chip(&mut self) -> Result<(), Fallo> {
        for _ in 0..VUELTAS {
            let estado = self.leer32(CHISR)?;
            self.escribir32(CHISR, estado)?;
            let estado = estado & 0xffff;
            if estado & BUZON != 0 && self.chip == 0x7961 {
                self.escribir32(PH2DSM0R, 1)?;
            }
            if estado & COLA_VACIA != 0 {
                self.libre = true;
            }
            self.mandar_siguiente()?;
            if estado & LLEGO != 0 {
                let largo = (self.leer32(CRPLR)? >> 16) as usize;
                self.recibir(largo)?;
            }
            if estado == 0 {
                break;
            }
        }
        Ok(())
    }

    fn anotar_fallo(&mut self, e: Fallo) {
        if e.causa == Causa::Ausente || self.tarjeta.ausente() {
            self.ausente = true;
        } else {
            self.averia = Some(e.en("la tarjeta SDIO").texto);
        }
    }
}

impl Enlace for MtkSdio {
    fn transporte(&self) -> Transporte {
        Transporte::Sdio
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { voz: true, iso: false, despierta: true }
    }

    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio> {
        if self.ausente {
            return Err(ErrorEnvio::Ausente);
        }
        if self.suspendido {
            return Err(ErrorEnvio::Suspendido);
        }
        if self.salida.len() >= MAX_COLA {
            return Err(ErrorEnvio::Lleno);
        }
        let largo = datos.len().saturating_add(CABECERA);
        let marcado = u16::try_from(largo).map_err(|_| ErrorEnvio::Medida)?;
        let mut trama = Vec::with_capacity(largo.next_multiple_of(BLOQUE));
        trama.extend_from_slice(&marcado.to_le_bytes());
        trama.extend_from_slice(&[0, 0, tipo as u8]);
        trama.extend_from_slice(datos);
        trama.resize(largo.next_multiple_of(BLOQUE), 0);
        self.salida.push_back(trama);
        self.mandar_siguiente().map_err(|e| {
            self.anotar_fallo(e);
            ErrorEnvio::Ausente
        })
    }

    fn esperar(&mut self, plazo_ms: u32) -> Result<Option<PaqueteHci>, Fallo> {
        let fin = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
        loop {
            self.atender_chip()?;
            if let Some(p) = self.llegados.pop_front() {
                return Ok(Some(p));
            }
            if monotonico() >= fin {
                return Ok(None);
            }
            espera::pausa_ms(1);
        }
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.tarjeta.vincular_interrupcion(&self.avisos, AVISO_IRQ)?;
        self.avisos.avisar(0, [0; 4])
    }

    fn detener(&mut self) {}

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        if !self.suspendido && !self.ausente {
            let r = self.atender_chip().and_then(|()| self.tarjeta.confirmar_interrupcion());
            if let Err(e) = r {
                self.anotar_fallo(e);
            }
        }
        Novedades { paquetes: self.llegados.drain(..).collect(), averia: self.averia.take() }
    }

    fn suspender(&mut self, despertar: bool) -> Vec<String> {
        let mut notas = Vec::new();
        if let Err(e) = self.tarjeta.mantener_encendida(despertar) {
            notas.push(e.texto);
        }
        if !despertar && let Err(e) = self.escribir32(CHLPCR, APAGAR_IRQ) {
            notas.push(e.texto);
        }
        if let Err(e) = self.ceder() {
            notas.push(e.texto);
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.suspendido = false;
        self.tomar()?;
        self.escribir32(CHLPCR, HABILITAR_IRQ)?;
        self.tarjeta.confirmar_interrupcion()?;
        self.avisos.avisar(0, [0; 4])
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.salida.clear();
        self.llegados.clear();
        self.averia = None;
        self.tarjeta.reiniciar()?;
        self.encender()
    }

    fn ausente(&self) -> bool {
        self.ausente || self.tarjeta.ausente()
    }

    fn describir(&self) -> String {
        format!("SDIO propio de MediaTek {:04x}:{:04x}", self.tarjeta.fabricante(), self.tarjeta.aparato())
    }
}

impl Canal for Vigilado<MtkSdio> {
    fn wmt(&mut self, parametros: &[u8]) -> Result<Vec<u8>, Fallo> {
        wmt::por_suceso(self, parametros)
    }
}

fn preparar(
    e: &mut Vigilado<MtkSdio>,
    diario: &mut Diario,
    firmware: &Firmware,
    chip: u32,
) -> Result<Preparado, Fallo> {
    match chip {
        0x7663 | 0x7668 => wmt::preparar_76(e, diario, firmware, chip)?,
        0x7902 | 0x7961 => {
            let id = wmt::leer_registro(e, 0x7001_0200)?;
            let version = wmt::leer_registro(e, 0x8002_1004)?;
            let nombre = wmt::nombre_79(id, version, false);
            wmt::bajar_79(e, firmware, &nombre, id)?;
            // El firmware nuevo arranca al recibir el mando y devolverlo.
            e.enlace().ceder()?;
            e.enlace().tomar()?;
            wmt::encender(e)?;
            diario.anotar(nombre);
        }
        _ => return Err(Fallo::no_soportado(&format!("un MediaTek SDIO {chip:#x}"))),
    }
    let v = reiniciar_y_leer_version(e)?;
    wmt::anotar_direccion(e, diario);
    Ok(Preparado { chip: format!("MediaTek MT{chip:04x} (Bluetooth {})", v.bluetooth()), ajustes: Vec::new() })
}

pub fn abrir(
    tarjeta: Box<dyn AparatoSdio>,
    avisos: Avisos,
    diario: Diario,
    firmware: Firmware,
    chip: u32,
) -> Result<Box<dyn ControladorBluetooth>, Fallo> {
    let mut enlace = MtkSdio {
        tarjeta,
        avisos,
        chip,
        salida: VecDeque::new(),
        libre: true,
        llegados: VecDeque::new(),
        averia: None,
        suspendido: false,
        ausente: false,
    };
    enlace.encender()?;
    let adaptador = Adaptador::nuevo(
        Vigilado::nuevo(enlace, wmt::vigia()),
        diario,
        Box::new(move |e: &mut Vigilado<MtkSdio>, d: &mut Diario| preparar(e, d, &firmware, chip)),
    )?;
    Ok(Box::new(adaptador))
}
