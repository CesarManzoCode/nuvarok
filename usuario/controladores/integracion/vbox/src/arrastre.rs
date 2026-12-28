//! Los archivos que se arrastran a la ventana de VirtualBox
//! (`VBoxDragAndDropSvc`), solo del anfitrión al equipo. El servicio pide el
//! mensaje que sigue y lo recoge con una llamada del mismo número.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::integracion::{Suceso, nombre_valido};

use crate::hgcm::{Estado, Hgcm, P, Respuesta};

/// Funciones del invitado.
const CONECTAR: u32 = 10;
const RASGOS: u32 = 12;
const PEDIR_MENSAJE: u32 = 300;
const ACEPTAR: u32 = 400;
const PEDIR_DATOS: u32 = 401;
const AVANCE: u32 = 402;
/// Mensajes del anfitrión; su número es también el de la función que los recoge.
const ENTRA: u32 = 200;
const SE_MUEVE: u32 = 201;
const SALE: u32 = 202;
const SOLTADO: u32 = 203;
const CANCELA: u32 = 204;
const DATOS: u32 = 205;
const CARPETA: u32 = 207;
const CONTENIDO: u32 = 208;
const ARCHIVO: u32 = 209;
const CABECERA_DATOS: u32 = 210;
/// `VBOX_DND_GF_1_MUST_BE_ONE`.
const RASGO_OBLIGADO: u64 = 1 << 63;
const COPIAR: u32 = 1;
const COMPLETO: u32 = 2;
const CON_ERROR: u32 = 4;
const PROTOCOLO: u32 = 3;
const TROZO: usize = 64 * 1024;
const NOMBRE: usize = 4096;
const LISTA: &[u8] = b"text/uri-list";
/// Mensajes seguidos que se atienden antes de dejar respirar al servicio.
const SEGUIDOS: usize = 64;

struct Actual {
    id: u32,
    faltan: u64,
}

struct Recepcion {
    bytes: u64,
    objetos: u64,
    actual: Option<Actual>,
}

pub struct Arrastre {
    cliente: u32,
    espera: Option<u32>,
    /// Lo que está encima de la ventana son archivos.
    con_archivos: bool,
    recepcion: Option<Recepcion>,
    siguiente: u32,
    /// Quedaron mensajes por atender.
    pub seguir: bool,
}

/// Hasta el primer cero.
fn texto_c(d: &[u8]) -> &[u8] {
    d.split(|&b| b == 0).next().unwrap_or_default()
}

/// El nombre con que se guarda: las carpetas quedan dentro del nombre.
fn aplanar(ruta: &str) -> String {
    let mut n = String::new();
    for c in ruta.trim_matches('/').chars() {
        if c == '/' {
            n.push_str(" - ");
        } else if c.is_control() {
            n.push('_');
        } else {
            n.push(c);
        }
        if n.len() > 250 {
            n.pop();
            break;
        }
    }
    if nombre_valido(&n) { n } else { String::from("recibido") }
}

impl Arrastre {
    pub fn abrir(h: &Hgcm, sucesos: &mut Vec<Suceso>) -> Result<Arrastre, Fallo> {
        let cliente = h.conectar("VBoxDragAndDropSvc")?;
        h.llamar(cliente, CONECTAR, &[P::E32(0), P::E32(PROTOCOLO), P::E32(0)])?.bien("usar arrastrar y soltar")?;
        // Los anfitriones anteriores no la tienen: no pasa nada.
        let _ = h.llamar(cliente, RASGOS, &[P::E64(0), P::E64(RASGO_OBLIGADO)]);
        let mut a = Arrastre { cliente, espera: None, con_archivos: false, recepcion: None, siguiente: 1, seguir: false };
        a.avanzar(h, sucesos);
        Ok(a)
    }

    /// Pide mensajes hasta que uno quede pendiente.
    fn avanzar(&mut self, h: &Hgcm, sucesos: &mut Vec<Suceso>) {
        self.seguir = false;
        for _ in 0..SEGUIDOS {
            match h.empezar(self.cliente, PEDIR_MENSAJE, &[P::E32(0), P::E32(0), P::E32(1)]) {
                Ok(Estado::Pendiente(ficha)) => {
                    self.espera = Some(ficha);
                    return;
                }
                Ok(Estado::Hecha(r)) => {
                    if !self.recibido(h, r, sucesos) {
                        return;
                    }
                }
                Err(f) => {
                    self.fracasar(h, f, sucesos);
                    return;
                }
            }
        }
        self.seguir = true;
    }

    pub fn atender(&mut self, h: &Hgcm, sucesos: &mut Vec<Suceso>) {
        if let Some(ficha) = self.espera {
            let Some(r) = h.tomar(ficha) else { return };
            self.espera = None;
            match r {
                Ok(r) => {
                    if !self.recibido(h, r, sucesos) {
                        return;
                    }
                }
                Err(f) => return self.fracasar(h, f, sucesos),
            }
        } else if !self.seguir {
            return;
        }
        self.avanzar(h, sucesos);
    }

    /// `false` si no hay que seguir pidiendo.
    fn recibido(&mut self, h: &Hgcm, r: Respuesta, sucesos: &mut Vec<Suceso>) -> bool {
        if r.resultado < 0 {
            sucesos.push(Suceso::Aviso(format!("arrastrar de VirtualBox: dejó de atender (código {})", r.resultado)));
            return false;
        }
        if let Err(f) = self.mensaje(h, r.e32(0), sucesos) {
            self.fracasar(h, f, sucesos);
        }
        true
    }

    fn fracasar(&mut self, h: &Hgcm, f: Fallo, sucesos: &mut Vec<Suceso>) {
        sucesos.push(Suceso::Aviso(format!("arrastrar de VirtualBox: {}", f)));
        if self.abandonar(sucesos) {
            // Si ni esto se puede decir, el anfitrión lo dará por perdido.
            let _ = self.avance(h, CON_ERROR);
        }
    }

    /// Deja lo que venía llegando; `true` si algo venía.
    fn abandonar(&mut self, sucesos: &mut Vec<Suceso>) -> bool {
        let Some(r) = self.recepcion.take() else { return false };
        if let Some(a) = r.actual {
            sucesos.push(Suceso::Termina { archivo: a.id, completo: false });
        }
        true
    }

    fn avance(&self, h: &Hgcm, estado: u32) -> Result<(), Fallo> {
        h.llamar(self.cliente, AVANCE, &[P::E32(0), P::E32(estado), P::E32(100), P::E32(0)])?;
        Ok(())
    }

    fn mensaje(&mut self, h: &Hgcm, mensaje: u32, sucesos: &mut Vec<Suceso>) -> Result<(), Fallo> {
        match mensaje {
            ENTRA | SE_MUEVE | SOLTADO => {
                let r = h
                    .llamar(
                        self.cliente,
                        mensaje,
                        &[
                            P::E32(0),
                            P::E32(0),
                            P::E32(0),
                            P::E32(0),
                            P::E32(0),
                            P::E32(0),
                            P::Sale(TROZO),
                            P::E32(0),
                        ],
                    )?
                    .bien("saber qué se arrastra")?;
                if mensaje == ENTRA {
                    self.con_archivos = r.datos(6).windows(LISTA.len()).any(|v| v == LISTA);
                }
                if mensaje == SOLTADO {
                    if self.con_archivos {
                        let mut formato = LISTA.to_vec();
                        formato.push(0);
                        let largo = formato.len() as u32;
                        h.llamar(self.cliente, PEDIR_DATOS, &[P::E32(0), P::Entra(&formato), P::E32(largo)])?
                            .bien("pedir los archivos")?;
                    }
                } else {
                    let accion = if self.con_archivos { COPIAR } else { 0 };
                    h.llamar(self.cliente, ACEPTAR, &[P::E32(0), P::E32(accion)])?.bien("aceptar lo arrastrado")?;
                }
            }
            SALE | CANCELA => {
                h.llamar(self.cliente, mensaje, &[P::E32(0)])?;
                self.con_archivos = false;
                self.abandonar(sucesos);
            }
            CABECERA_DATOS => self.cabecera(h, sucesos)?,
            CARPETA => {
                h.llamar(self.cliente, CARPETA, &[P::E32(0), P::Sale(NOMBRE), P::E32(NOMBRE as u32), P::E32(0)])?
                    .bien("recibir una carpeta")?;
                if let Some(r) = &mut self.recepcion {
                    r.objetos = r.objetos.saturating_sub(1);
                }
            }
            ARCHIVO => self.archivo(h, sucesos)?,
            CONTENIDO => self.contenido(h, sucesos)?,
            otro => return Err(Fallo::protocolo(format!("el anfitrión mandó un mensaje desconocido ({})", otro))),
        }
        self.cerrar_si_llego(h)
    }

    /// Lo que anuncia una entrega: cuánto y cuántas cosas vienen. Primero llega
    /// la lista de nombres, que no hace falta: cada archivo trae el suyo.
    fn cabecera(&mut self, h: &Hgcm, sucesos: &mut Vec<Suceso>) -> Result<(), Fallo> {
        self.abandonar(sucesos);
        let r = h
            .llamar(
                self.cliente,
                CABECERA_DATOS,
                &[
                    P::E32(0),
                    P::E32(0),
                    P::E32(0),
                    P::E64(0),
                    P::E32(0),
                    P::Sale(TROZO),
                    P::E32(0),
                    P::E64(0),
                    P::E32(0),
                    P::E32(0),
                    P::Sale(0),
                    P::E32(0),
                ],
            )?
            .bien("saber qué viene")?;
        let (total, meta, objetos) = (r.e64(3), u64::from(r.e32(4)), r.e64(7));
        let mut quedan = meta;
        while quedan > 0 {
            let pide = quedan.min(TROZO as u64) as usize;
            let r = h
                .llamar(self.cliente, DATOS, &[P::E32(0), P::Sale(pide), P::E32(0), P::Sale(0), P::E32(0)])?
                .bien("recibir la lista")?;
            let n = u64::from(r.e32(2)).min(quedan);
            if n == 0 {
                return Err(Fallo::protocolo("el anfitrión no manda la lista que anunció"));
            }
            quedan -= n;
        }
        self.recepcion = Some(Recepcion { bytes: total.saturating_sub(meta), objetos, actual: None });
        Ok(())
    }

    fn archivo(&mut self, h: &Hgcm, sucesos: &mut Vec<Suceso>) -> Result<(), Fallo> {
        let r = h
            .llamar(
                self.cliente,
                ARCHIVO,
                &[P::E32(0), P::Sale(NOMBRE), P::E32(NOMBRE as u32), P::E32(0), P::E32(0), P::E64(0)],
            )?
            .bien("recibir un archivo")?;
        let nombre = aplanar(&String::from_utf8_lossy(texto_c(r.datos(1))));
        let tamano = r.e64(5);
        let id = self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1);
        let Some(recepcion) = &mut self.recepcion else {
            return Err(Fallo::protocolo("un archivo que no se había anunciado"));
        };
        if recepcion.actual.is_some() {
            return Err(Fallo::protocolo("un archivo antes de terminar el anterior"));
        }
        sucesos.push(Suceso::Empieza { archivo: id, nombre, tamano });
        if tamano == 0 {
            sucesos.push(Suceso::Termina { archivo: id, completo: true });
            recepcion.objetos = recepcion.objetos.saturating_sub(1);
        } else {
            recepcion.actual = Some(Actual { id, faltan: tamano });
        }
        Ok(())
    }

    fn contenido(&mut self, h: &Hgcm, sucesos: &mut Vec<Suceso>) -> Result<(), Fallo> {
        let r = h
            .llamar(self.cliente, CONTENIDO, &[P::E32(0), P::Sale(TROZO), P::E32(0), P::Sale(0), P::E32(0)])?
            .bien("recibir el contenido")?;
        let datos = r.datos(1);
        let n = (r.e32(2) as usize).min(datos.len());
        let Some(recepcion) = &mut self.recepcion else {
            return Err(Fallo::protocolo("contenido que no se había anunciado"));
        };
        let Some(actual) = &mut recepcion.actual else {
            return Err(Fallo::protocolo("contenido sin archivo"));
        };
        if n as u64 > actual.faltan {
            return Err(Fallo::protocolo("el anfitrión manda más de lo que anunció"));
        }
        if n > 0 {
            sucesos.push(Suceso::Trozo { archivo: actual.id, datos: datos.get(..n).unwrap_or_default().to_vec() });
        }
        actual.faltan -= n as u64;
        recepcion.bytes = recepcion.bytes.saturating_sub(n as u64);
        if actual.faltan == 0 {
            sucesos.push(Suceso::Termina { archivo: actual.id, completo: true });
            recepcion.actual = None;
            recepcion.objetos = recepcion.objetos.saturating_sub(1);
        }
        Ok(())
    }

    fn cerrar_si_llego(&mut self, h: &Hgcm) -> Result<(), Fallo> {
        let llego = self.recepcion.as_ref().is_some_and(|r| r.objetos == 0 && r.bytes == 0 && r.actual.is_none());
        if llego {
            self.recepcion = None;
            self.avance(h, COMPLETO)?;
        }
        Ok(())
    }

    pub fn cerrar(mut self, h: &Hgcm, sucesos: &mut Vec<Suceso>) -> Result<(), Fallo> {
        self.abandonar(sucesos);
        if let Some(f) = self.espera {
            h.cancelar(f);
        }
        h.desconectar(self.cliente)
    }
}
