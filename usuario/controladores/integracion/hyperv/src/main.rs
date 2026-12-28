//! La copia de archivos de Hyper-V hacia el huésped (`Copy-VMFile`): un canal de
//! VMBus con mensajes de servicio de integración. Lo que llega se guarda como
//! lo arrastrado desde otros anfitriones. Los datos, en I-084. Declaración:
//! `docs/declaraciones/ctl-integracion-hyperv.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::vmbus::CanalVmbus;
use controlador::familias::integracion::{ControladorIntegracion, Integracion, Suceso, nombre_valido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Con, Contexto, Fallo, Regla};

/// 34d14be3-dee4-41c8-9ae7-6b174977c192, en el orden de memoria.
const COPIA: [u8; 16] = [0xe3, 0x4b, 0xd1, 0x34, 0xe4, 0xde, 0xc8, 0x41, 0x9a, 0xe7, 0x6b, 0x17, 0x49, 0x77, 0xc1, 0x92];

const AVISO: u32 = 0;
const ANILLO: usize = 16 * 1024;
/// Versiones, con la mayor en los 16 bits bajos: marco hasta 3 y mensajes 1.1.
const MARCO_MAXIMO: u16 = 3;
const MENSAJES: (u16, u16) = (1, 1);
const NEGOCIAR: u16 = 0;
const TIPO_COPIA: u16 = 7;
/// Operaciones de la copia.
const EMPEZAR: u32 = 0;
const ESCRIBIR: u32 = 1;
const COMPLETAR: u32 = 2;
const CANCELAR: u32 = 3;
const BIEN: u32 = 0;
const FALLO: u32 = 0x8000_4005;
/// Banderas de la respuesta: transacción y respuesta.
const RESPUESTA: u8 = 1 | 4;
/// Desplazamientos: cabecera de tubería (8) y cabecera del mensaje (20).
const TIPO: usize = 12;
const LARGO: usize = 18;
const ESTADO: usize = 20;
const BANDERAS: usize = 25;
const CUERPO: usize = 28;
/// El nombre mide como mucho 260 letras; va tras la cabecera de la copia.
const NOMBRE: usize = CUERPO + 36;
const LARGO_DE_RUTA: usize = 520;
const TAMANO: usize = NOMBRE + 2 * LARGO_DE_RUTA + 4;
const DESDE: usize = CUERPO + 40;
const CUANTOS: usize = CUERPO + 48;
const DATOS: usize = CUERPO + 52;

controlador::modulo! {
    nombre: "ctl-integracion-hyperv",
    familia: Integracion,
    reglas: &[Regla::vmbus(COPIA)],
    firmware: &[],
    iniciar: iniciar,
}

/// La copia en curso.
struct EnCurso {
    numero: u32,
    escrito: u64,
    total: u64,
}

struct Copia {
    canal: Box<dyn CanalVmbus>,
    avisos: Avisos,
    abierto: bool,
    con_sesion: bool,
    actual: Option<EnCurso>,
    numeros: u32,
    diario: Diario,
}

fn u16_de(d: &[u8], en: usize) -> u16 {
    d.get(en..en + 2).and_then(|b| b.try_into().ok()).map_or(0, u16::from_le_bytes)
}

fn u32_de(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn u64_de(d: &[u8], en: usize) -> u64 {
    d.get(en..en + 8).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes)
}

fn poner(d: &mut [u8], en: usize, v: &[u8]) {
    if let Some(destino) = d.get_mut(en..en + v.len()) {
        destino.copy_from_slice(v);
    }
}

/// El nombre del archivo, del texto UTF-16 del mensaje.
fn nombre(m: &[u8]) -> String {
    let bytes = m.get(NOMBRE..NOMBRE + LARGO_DE_RUTA).unwrap_or_default();
    let unidades = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&u| u != 0);
    let entero: String = char::decode_utf16(unidades).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
    // Por si viene con su ruta, de Windows o de aquí.
    let ultima = entero.rsplit(['/', '\\']).next().unwrap_or_default();
    if nombre_valido(ultima) { String::from(ultima) } else { String::from("recibido") }
}

/// Contesta la negociación: la versión de marco más alta que no pase de la que
/// se habla y la de mensajes.
fn negociar(m: &mut [u8]) -> u32 {
    let (marcos, mensajes) = (usize::from(u16_de(m, CUERPO)), usize::from(u16_de(m, CUERPO + 2)));
    let lista = CUERPO + 8;
    if marcos == 0 || mensajes == 0 || m.len() < lista + 4 * (marcos + mensajes) {
        return FALLO;
    }
    let version = |i: usize| (u16_de(m, lista + 4 * i), u16_de(m, lista + 4 * i + 2));
    let marco = (0..marcos).map(version).filter(|&(mayor, menor)| (mayor, menor) <= (MARCO_MAXIMO, 0)).max();
    let mensaje = (marcos..marcos + mensajes).map(version).find(|&v| v == MENSAJES);
    let (Some(marco), Some(mensaje)) = (marco, mensaje) else { return FALLO };
    poner(m, CUERPO, &1u16.to_le_bytes());
    poner(m, CUERPO + 2, &1u16.to_le_bytes());
    for (i, (mayor, menor)) in [marco, mensaje].into_iter().enumerate() {
        poner(m, lista + 4 * i, &mayor.to_le_bytes());
        poner(m, lista + 4 * i + 2, &menor.to_le_bytes());
    }
    poner(m, LARGO, &16u16.to_le_bytes());
    BIEN
}

impl Copia {
    fn abrir(&mut self) -> Result<(), Fallo> {
        self.canal.abrir(ANILLO, ANILLO, &[], &self.avisos, AVISO).con("al abrir el canal de copia de archivos")?;
        self.abierto = true;
        Ok(())
    }

    fn abandonar(&mut self, sucesos: &mut Vec<Suceso>) {
        if let Some(c) = self.actual.take() {
            sucesos.push(Suceso::Termina { archivo: c.numero, completo: false });
        }
    }

    fn copiar_mensaje(&mut self, m: &[u8], sucesos: &mut Vec<Suceso>) -> u32 {
        match u32_de(m, CUERPO) {
            EMPEZAR => {
                self.abandonar(sucesos);
                // Sin nadie en el escritorio no hay dónde guardar.
                if !self.con_sesion || m.len() < TAMANO + 8 {
                    return FALLO;
                }
                self.numeros = self.numeros.wrapping_add(1);
                let (numero, total) = (self.numeros, u64_de(m, TAMANO));
                sucesos.push(Suceso::Empieza { archivo: numero, nombre: nombre(m), tamano: total });
                self.actual = Some(EnCurso { numero, escrito: 0, total });
                BIEN
            }
            ESCRIBIR => {
                let Some(c) = &mut self.actual else { return FALLO };
                let largo = u32_de(m, CUANTOS) as usize;
                let datos = largo.checked_add(DATOS).and_then(|fin| m.get(DATOS..fin));
                // Se guarda de corrido: solo sigue por donde iba.
                match datos {
                    Some(d) if u64_de(m, DESDE) == c.escrito && largo as u64 <= c.total.saturating_sub(c.escrito) => {
                        c.escrito += largo as u64;
                        sucesos.push(Suceso::Trozo { archivo: c.numero, datos: d.to_vec() });
                        BIEN
                    }
                    _ => {
                        self.abandonar(sucesos);
                        FALLO
                    }
                }
            }
            COMPLETAR => match self.actual.take() {
                Some(c) => {
                    let completo = c.escrito == c.total;
                    sucesos.push(Suceso::Termina { archivo: c.numero, completo });
                    if completo { BIEN } else { FALLO }
                }
                None => FALLO,
            },
            CANCELAR => {
                self.abandonar(sucesos);
                BIEN
            }
            _ => FALLO,
        }
    }

    fn mirar(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        // Con tope: el anfitrión no puede tenernos aquí para siempre.
        for _ in 0..64 {
            let p = match self.canal.recibir() {
                Ok(Some(p)) => p,
                Ok(None) => break,
                Err(f) => {
                    sucesos.push(Suceso::Aviso(format!("copia de archivos de Hyper-V: {}", f)));
                    break;
                }
            };
            let mut m = p.datos;
            if m.len() < CUERPO + 4 {
                continue;
            }
            let estado = match u16_de(&m, TIPO) {
                NEGOCIAR => negociar(&mut m),
                TIPO_COPIA => self.copiar_mensaje(&m, &mut sucesos),
                _ => FALLO,
            };
            poner(&mut m, ESTADO, &estado.to_le_bytes());
            poner(&mut m, BANDERAS, &[RESPUESTA]);
            if let Err(f) = self.canal.enviar(p.transaccion, &m, false) {
                sucesos.push(Suceso::Aviso(format!("copia de archivos de Hyper-V: {}", f)));
                break;
            }
        }
        sucesos
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorIntegracion>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    diario.anotar(String::from("copia de archivos de Hyper-V"));
    let mut copia = Copia {
        canal: aparato.vmbus()?,
        avisos,
        abierto: false,
        con_sesion: false,
        actual: None,
        numeros: 0,
        diario,
    };
    copia.abrir()?;
    Ok(Box::new(copia))
}

impl Comun for Copia {
    fn describir(&self) -> String {
        String::from("copia de archivos de Hyper-V")
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.canal.retirado()
    }

    fn suspender(&mut self) -> Vec<String> {
        // Lo que estuviera a medias lo descarta el anfitrión al reconectar.
        if self.abierto {
            if let Err(f) = self.canal.cerrar() {
                return alloc::vec![format!("no se cerró el canal: {}", f)];
            }
            self.abierto = false;
        }
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.abrir()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorIntegracion for Copia {
    fn anfitrion(&self) -> String {
        String::from("Hyper-V")
    }

    fn atender(&mut self, _numero: u32) -> Vec<Suceso> {
        self.mirar()
    }

    fn sesion(&mut self, activa: bool) -> Vec<Suceso> {
        self.con_sesion = activa;
        let mut sucesos = Vec::new();
        if !activa {
            self.abandonar(&mut sucesos);
        }
        sucesos
    }
}

impl Drop for Copia {
    fn drop(&mut self) {
        self.suspender();
    }
}
