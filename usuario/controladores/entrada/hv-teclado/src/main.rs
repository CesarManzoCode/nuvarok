//! El teclado sintético de Hyper-V, sobre un canal de VMBus: manda códigos de
//! teclado del juego 1. Los datos del protocolo, en I-084. Declaración:
//! `docs/declaraciones/ctl-entrada-hv-teclado.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::vmbus::CanalVmbus;
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Cambios, ControladorEntrada, Entrada, InfoAparato, Reanudacion, Salida, Suceso, clase,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla, espera};
use ps2::teclado::{Decodificador, Tecla};

/// f912ad6d-2b17-48ea-bd65-f927a61c7684, en el orden de memoria.
const TECLADO: [u8; 16] = [0x6d, 0xad, 0x12, 0xf9, 0x17, 0x2b, 0xea, 0x48, 0xbd, 0x65, 0xf9, 0x27, 0xa6, 0x1c, 0x76, 0x84];

const AVISO: u32 = 0;
const ANILLO: usize = 36 * 1024;
const PIDE_PROTOCOLO: u32 = 1;
const RESPUESTA_DE_PROTOCOLO: u32 = 2;
const PULSACION: u32 = 3;
/// Versión 1.0.
const VERSION: u32 = 1 << 16;
const ACEPTADO: u32 = 1;
const COMPLETADO: u16 = 0xB;

const ES_UNICODE: u32 = 1 << 0;
const ES_SOLTAR: u32 = 1 << 1;
const ES_E0: u32 = 1 << 2;
const ES_E1: u32 = 1 << 3;
/// Los códigos del juego 1 de la secuencia de Pausa.
const CONTROL: u8 = 0x1d;
const BLOQ_NUM: u8 = 0x45;
const PAGINA_TECLADO: u16 = 0x07;
const PAUSA: u16 = 0x48;

controlador::modulo! {
    nombre: "ctl-entrada-hv-teclado",
    familia: Entrada,
    reglas: &[Regla::vmbus(TECLADO)],
    firmware: &[],
    iniciar: iniciar,
}

fn u32_en(b: &[u8], d: usize) -> u32 {
    b.get(d..d + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

struct Teclado {
    canal: Box<dyn CanalVmbus>,
    avisos: Avisos,
    codigos: Decodificador,
    /// Lo que va detrás de una Pausa y no es una tecla.
    tras_pausa: u8,
    abierto: bool,
    ausente: bool,
    diario: Diario,
}

impl Teclado {
    fn conectar(&mut self) -> Result<(), Fallo> {
        self.canal.abrir(ANILLO, ANILLO, &[], &self.avisos, AVISO).con("al abrir el canal del teclado")?;
        self.abierto = true;
        let mut pedido = [0u8; 8];
        pedido[0..4].copy_from_slice(&PIDE_PROTOCOLO.to_le_bytes());
        pedido[4..8].copy_from_slice(&VERSION.to_le_bytes());
        self.canal.enviar(1, &pedido, true)?;
        let mut estado = None;
        let llego = espera::hasta(10_000_000, || {
            while let Ok(Some(p)) = self.canal.recibir() {
                if p.tipo != COMPLETADO && u32_en(&p.datos, 0) == RESPUESTA_DE_PROTOCOLO {
                    estado = Some(u32_en(&p.datos, 4));
                    return true;
                }
            }
            false
        });
        match estado {
            Some(e) if llego && e & ACEPTADO != 0 => Ok(()),
            Some(e) => Err(Fallo::no_soportado(&format!("Hyper-V no aceptó el protocolo del teclado ({:#x})", e))),
            None => Err(Fallo::nuevo(Causa::PlazoVencido, "Hyper-V no contestó al teclado")),
        }
    }

    fn tecla(&mut self, codigo: u16, banderas: u32, salida: &mut Salida) {
        // Las de Unicode son letras sin tecla: no tienen uso de HID.
        if banderas & ES_UNICODE != 0 {
            return;
        }
        let Ok(codigo) = u8::try_from(codigo & 0x7f) else { return };
        let soltando = banderas & ES_SOLTAR != 0;
        if banderas & ES_E1 != 0 {
            if codigo == CONTROL && !soltando {
                salida.push((1, Suceso::Tecla { pagina: PAGINA_TECLADO, uso: PAUSA, presionada: true }));
                salida.push((1, Suceso::Tecla { pagina: PAGINA_TECLADO, uso: PAUSA, presionada: false }));
                self.tras_pausa = 2;
            }
            return;
        }
        if self.tras_pausa != 0 && codigo == BLOQ_NUM && banderas & ES_E0 == 0 {
            self.tras_pausa -= 1;
            return;
        }
        if banderas & ES_E0 != 0 {
            self.codigos.byte(0xe0);
        }
        match self.codigos.byte(codigo | if soltando { 0x80 } else { 0 }) {
            Some(Tecla::Cambio(pagina, uso, presionada)) => salida.push((1, Suceso::Tecla { pagina, uso, presionada })),
            Some(Tecla::Golpe(uso)) => {
                salida.push((1, Suceso::Tecla { pagina: PAGINA_TECLADO, uso, presionada: true }));
                salida.push((1, Suceso::Tecla { pagina: PAGINA_TECLADO, uso, presionada: false }));
            }
            Some(Tecla::Pausa) | None => {}
        }
    }
}

impl Comun for Teclado {
    fn describir(&self) -> String {
        String::from("Teclado sintético de Hyper-V")
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.abierto {
            if let Err(f) = self.canal.cerrar() {
                return alloc::vec![format!("no se cerró el canal: {}", f)];
            }
            self.abierto = false;
        }
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.codigos.olvidar();
        self.tras_pausa = 0;
        self.conectar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorEntrada for Teclado {
    fn aparatos(&self) -> Vec<InfoAparato> {
        alloc::vec![InfoAparato {
            id: 1,
            clase: clase::TECLADO,
            nombre: String::from("Teclado de Hyper-V"),
            ..InfoAparato::default()
        }]
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        // Con tope: el anfitrión no puede tenernos aquí para siempre.
        for _ in 0..256 {
            match self.canal.recibir() {
                Ok(Some(p)) if p.tipo != COMPLETADO && u32_en(&p.datos, 0) == PULSACION && p.datos.len() >= 12 => {
                    let codigo = u16::from_le_bytes([p.datos[4], p.datos[5]]);
                    self.tecla(codigo, u32_en(&p.datos, 8), salida);
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(f) => {
                    cambios.notas.push(format!("teclado de Hyper-V: {}", f));
                    self.ausente = self.canal.retirado();
                    break;
                }
            }
        }
        cambios
    }
}

impl Drop for Teclado {
    fn drop(&mut self) {
        self.suspender();
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorEntrada>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let mut teclado = Teclado {
        canal: aparato.vmbus()?,
        avisos,
        codigos: Decodificador::nuevo(1),
        tras_pausa: 0,
        abierto: false,
        ausente: false,
        diario,
    };
    teclado.conectar()?;
    Ok(Box::new(teclado))
}
