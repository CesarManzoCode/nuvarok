//! Teclados, ratones, mandos y demás aparatos HID por Bluetooth. El servicio
//! `bluetooth` habla con ellos (HIDP o GATT) y los publica; aquí se les pone el
//! controlador HID común, que entiende cualquiera por su descriptor.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::entrada::{Conexion, ControladorEntrada, Entrada, Reanudacion};
use controlador::{Avisos, Causa, Contexto, Fallo, Regla};
use hid::descriptor::TipoInforme;
use hid::{ControladorHid, Datos, Llegada, Transporte, Validez};
use nv::Canal;
use nv::interfaz::{Paquete, modo_espera, senales};
use nv::tiempo::{Duracion, plazo_en};
use puente_bluetooth::{Lector, Mensaje, hid as puente, leer_respuesta, texto};

controlador::modulo! {
    nombre: "ctl-entrada-bluetooth",
    familia: Entrada,
    reglas: &[Regla::otro("bluetooth-hid", "*")],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO_CANAL: u32 = 1;
const PLAZO: Duracion = Duracion::desde_s(4);
/// Mensajes que se atienden de una vez.
const MAX_POR_VUELTA: usize = 64;

struct Puente {
    canal: Canal,
    avisos: Avisos,
    nombre: String,
    ausente: bool,
}

impl Puente {
    fn llamar(&mut self, m: Mensaje, que: &str) -> Result<Vec<u8>, Fallo> {
        if self.ausente {
            return Err(Fallo::ausente(que));
        }
        let r = self.canal.llamar(&m.0, plazo_en(PLAZO)).map_err(|e| {
            if e == nv::Error::ParCerrado {
                self.ausente = true;
            }
            Fallo::sistema(que, e)
        })?;
        leer_respuesta(&r.datos).map(<[u8]>::to_vec).map_err(|t| Fallo::nuevo(Causa::Rechazado, format!("{que}: {t}")))
    }

    fn perder(&mut self) {
        self.ausente = true;
        self.avisos.cancelar(AVISO_CANAL);
    }
}

impl Transporte for Puente {
    fn describir(&self) -> String {
        format!("HID por Bluetooth: {}", self.nombre)
    }

    fn pedir(&mut self, tipo: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        let m = Mensaje::nuevo(puente::pedido::PEDIR).u8(tipo as u8).u8(id).u16(u16::try_from(largo).unwrap_or(u16::MAX));
        self.llamar(m, "pedir un informe")
    }

    fn poner(&mut self, tipo: TipoInforme, id: u8, datos: &[u8]) -> Result<(), Fallo> {
        let m = Mensaje::nuevo(puente::pedido::PONER).u8(tipo as u8).u8(id).resto(datos);
        self.llamar(m, "poner un informe").map(drop)
    }

    fn empezar(&mut self, _mayor: usize) -> Result<(), Fallo> {
        self.avisos.observar(AVISO_CANAL, self.canal.manija(), senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Llegada {
        let mut llegada = Llegada::default();
        for _ in 0..MAX_POR_VUELTA {
            match self.canal.leer() {
                Ok(m) => {
                    let mut l = Lector::nuevo(&m.datos);
                    match l.u32() {
                        Some(puente::aviso::INFORME) => llegada.informes.push(l.resto().to_vec()),
                        Some(puente::aviso::REINICIADO) => llegada.reiniciado = true,
                        _ => {}
                    }
                }
                Err(nv::Error::DebeEsperar) => break,
                Err(e) => {
                    llegada.notas.push(format!("se cerró el canal con Bluetooth: {}", e.nombre()));
                    self.perder();
                    break;
                }
            }
        }
        llegada
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self, despertar: bool) -> Vec<String> {
        let m = Mensaje::nuevo(puente::pedido::SUSPENDER).u8(u8::from(despertar));
        match self.llamar(m, "suspender") {
            Ok(_) => Vec::new(),
            Err(f) => Vec::from([format!("{f}")]),
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.llamar(Mensaje::nuevo(puente::pedido::REANUDAR), "reanudar")?;
        Ok(Reanudacion::default())
    }
}

/// El primer mensaje: quién es el aparato y su descriptor de informes.
fn presentacion(canal: &Canal) -> Result<(u16, u16, u16, String, Vec<u8>), Fallo> {
    let m = canal.esperar_mensaje(plazo_en(PLAZO)).map_err(|e| Fallo::sistema("esperar el descriptor", e))?;
    let mut l = Lector::nuevo(&m.datos);
    let leido = (|| {
        if l.u32()? != puente::aviso::DESCRIPTOR {
            return None;
        }
        let (fabricante, producto, version) = (l.u16()?, l.u16()?, l.u16()?);
        let nombre = texto(&mut l)?;
        let descriptor = puente_bluetooth::bytes(&mut l)?.to_vec();
        Some((fabricante, producto, version, nombre, descriptor))
    })();
    leido.ok_or_else(|| Fallo::protocolo("el primer mensaje de Bluetooth no es el descriptor"))
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { nombre: ruta, aparato, avisos, diario, .. } = contexto;
    let controlador::AparatoModulo::Otro { conexion, .. } = aparato else {
        return Err(Fallo::no_soportado("lo entregado no es un aparato de Bluetooth"));
    };
    let canal = *conexion.downcast::<Canal>().map_err(|_| Fallo::protocolo("lo entregado no es un canal"))?;
    let (fabricante, producto, version, nombre, descriptor) = presentacion(&canal)?;
    let puente = Puente { canal, avisos, nombre: nombre.clone(), ausente: false };
    let datos = Datos {
        nombre,
        fabricante,
        producto,
        version,
        conexion: Conexion::Bluetooth,
        ruta,
        validez: Validez::Punta,
    };
    ControladorHid::arrancar(puente, &descriptor, datos, diario)
}
