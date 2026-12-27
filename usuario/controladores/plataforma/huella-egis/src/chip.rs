//! Los de Egis que comparan en el chip. Cada orden va como `EGIS`, dos bytes de
//! comprobación y la carga; la respuesta empieza con `SIGE`. El dedo se anuncia
//! por interrupción.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::llamada::azar_obtener;
use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use lector_huella::{Donde, Enlace, Ficha, Guardada, Sensor};

const ORDENES: u8 = 0x02;
const RESPUESTAS: u8 = 0x81;
const AVISOS: u8 = 0x83;
const PLAZO: u32 = 5000;
const LARGO_RESPUESTA: usize = 4096;
const CABECERA: [u8; 8] = [b'E', b'G', b'I', b'S', 0, 0, 0, 1];
/// Bytes de un identificador de huella.
const LARGO_ID: usize = 32;
/// Dónde empiezan los identificadores en la lista.
const INICIO_LISTA: usize = 14;
/// Dónde viene el identificador de la huella que coincidió.
const INICIO_HALLADA: usize = 46;
const HUELLAS_MAXIMAS: usize = 10;
const INTENTOS: u8 = 24;
const HUELLAS_ETU905: usize = 12;

const VERSION: &[u8] = &[0x00, 0x00, 0x00, 0x07, 0x50, 0x7f, 0x00, 0x00, 0x00, 0x00, 0x0c];
const LISTAR: &[u8] = &[0x00, 0x00, 0x00, 0x07, 0x50, 0x19, 0x04, 0x00, 0x00, 0x01, 0x40];
const REINICIAR_SENSOR: &[u8] = &[0x00, 0x00, 0x00, 0x04, 0x50, 0x1a, 0x00, 0x00];
const COMPROBAR_SENSOR: &[u8] = &[0x00, 0x00, 0x00, 0x04, 0x50, 0x17, 0x02, 0x00];
const IDENTIFICAR: &[u8] = &[0x00, 0x00, 0x00, 0x04, 0x50, 0x17, 0x01, 0x01];
const INSCRIBIR: &[u8] = &[0x00, 0x00, 0x00, 0x04, 0x50, 0x17, 0x01, 0x00];
const EMPEZAR: &[u8] = &[0x00, 0x00, 0x00, 0x07, 0x50, 0x16, 0x01, 0x00, 0x00, 0x00, 0x20];
const CAPTURAR: &[u8] = &[0x00, 0x00, 0x00, 0x04, 0x50, 0x16, 0x02, 0x01];
const LEER_CAPTURA: &[u8] = &[0x00, 0x00, 0x00, 0x07, 0x50, 0x16, 0x02, 0x02, 0x00, 0x00, 0x02];
const GUARDAR_EMPEZAR: &[u8] = &[0x00, 0x00, 0x00, 0x07, 0x50, 0x16, 0x05, 0x00, 0x00, 0x00, 0x20];
const GUARDAR: &[u8] = &[0x00, 0x00, 0x00, 0x27, 0x50, 0x16, 0x03, 0x00, 0x00, 0x00, 0x20];

// Las propias del ETU905.
const ABRIR_SESION: &[u8] = &[
    0x00, 0x00, 0x00, 0x29, 0x50, 0x81, 0x80, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x12, 0x00, b'E', b'g', b'i', b's', b'F', b'P', b'S', b'e', b's',
    b's', b'i', b'o', b'n', 0x00, 0x51, 0xc6, 0xbd, 0x71,
];
const DUPLICADA: &[u8] = &[0x00, 0x00, 0x00, 0x04, 0x50, 0x16, 0x05, 0x00];
const DEJAR_DE_IDENTIFICAR: &[u8] = &[0x00, 0x00, 0x00, 0x04, 0x50, 0x04, 0x01, 0x00];
const RESULTADO_DE_DEJAR: &[u8] = &[0x00, 0x00, 0x00, 0x04, 0x50, 0x04, 0x02, 0x00];
const GUARDAR_905: &[u8] = &[0x00, 0x00, 0x00, 0x50, 0x50, 0x16, 0x03, 0x00, 0x00, 0x00, 0x49];
/// Lo que sigue al prefijo al guardar: tres parámetros y 68 bytes que empiezan
/// con el identificador.
const PARAMETROS_905: [u8; 5] = [0, 0, 0, 32, 0];
const DATOS_905: usize = 68;

/// Finales de respuesta.
const BIEN: [u8; 2] = [0x90, 0x00];
/// «No coincide» al identificar y «no está» al comprobar antes de inscribir.
const NO_ESTA: [u8; 2] = [0x90, 0x04];

/// Lo que hace que la suma de palabras (alto primero) dé 0 módulo 0xFFFF.
fn comprobacion(v: &[u8]) -> u16 {
    let suma: u64 = v.chunks(2).map(|c| u64::from(c[0]) << 8 | u64::from(c.get(1).copied().unwrap_or(0))).sum();
    0xffff - (suma % 0xffff) as u16
}

fn paquete(carga: &[u8]) -> Vec<u8> {
    let mut v = CABECERA.to_vec();
    v.extend_from_slice(&[0, 0]);
    v.extend_from_slice(carga);
    let c = comprobacion(&v);
    v[8..10].copy_from_slice(&c.to_be_bytes());
    v
}

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(format!("el lector Egis contestó mal a {}", que))
}

fn guardada(id: &[u8]) -> Guardada {
    let texto = String::from_utf8_lossy(id);
    let nombre = String::from(texto.trim_end_matches('\0').split('#').next().unwrap_or_default());
    Guardada { nombre, datos: id.to_vec() }
}

pub struct Chip {
    dato: u64,
    /// Si quedó una identificación empezada (el ETU905 la quiere cerrada).
    identificando: bool,
}

impl Chip {
    pub fn nuevo(dato: u64) -> Chip {
        Chip { dato, identificando: false }
    }

    fn es_905(&self) -> bool {
        self.dato & crate::ETU905 != 0
    }

    fn lugares(&self) -> usize {
        if self.es_905() { HUELLAS_ETU905 } else { HUELLAS_MAXIMAS }
    }

    fn tomas(&self) -> u8 {
        if self.es_905() {
            return 12;
        }
        if self.dato & crate::VEINTE_TOMAS != 0 { 20 } else { 10 }
    }

    async fn pedir(&mut self, e: &Enlace, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        e.escribir(ORDENES, &paquete(carga))?;
        let r = e.leer(RESPUESTAS, LARGO_RESPUESTA, PLAZO).await?;
        if !r.starts_with(b"SIGE") {
            return Err(mal("una orden"));
        }
        Ok(r)
    }

    async fn esperar_dedo(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.suceso(SucesoHuella::PonerDedo);
        // El aviso llega con un byte menos de lo que anuncia; basta con que llegue.
        e.leer(AVISOS, 64, 0).await?;
        e.suceso(SucesoHuella::QuitarDedo);
        Ok(())
    }

    async fn ids(&mut self, e: &Enlace) -> Result<Vec<Vec<u8>>, Fallo> {
        let r = self.pedir(e, LISTAR).await?;
        let cuerpo = r.get(INICIO_LISTA..).unwrap_or_default();
        Ok(cuerpo.chunks_exact(LARGO_ID).take(self.lugares()).map(<[u8]>::to_vec).collect())
    }

    /// La orden que compara la última lectura contra los identificadores dados.
    async fn comprobar(&mut self, e: &Enlace, ids: &[Vec<u8>]) -> Result<Vec<u8>, Fallo> {
        let marca = if self.dato & crate::COMPROBACION_2 != 0 { 0x80 } else { 0x00 };
        let n = (ids.len() as u16 + 1) * 32;
        let mut v = vec![0, 0];
        v.extend_from_slice(&(n + 9).to_be_bytes());
        v.extend_from_slice(&[0x50, 0x17, 0x03, marca, 0x00]);
        v.extend_from_slice(&n.to_be_bytes());
        v.extend_from_slice(&[0; LARGO_ID]);
        for id in ids {
            v.extend_from_slice(id);
        }
        v.extend_from_slice(&[0x00, 0x40]);
        self.pedir(e, &v).await
    }

    async fn quitar(&mut self, e: &Enlace, ids: &[&[u8]]) -> Result<(), Fallo> {
        let n = ids.len() as u16 * 32;
        let mut v = vec![0, 0];
        v.extend_from_slice(&(n + 7).to_be_bytes());
        v.extend_from_slice(&[0x50, 0x18, 0x04, 0x00, 0x00]);
        v.extend_from_slice(&n.to_be_bytes());
        for id in ids {
            v.extend_from_slice(id);
        }
        let r = self.pedir(e, &v).await?;
        if r.get(10..16) == Some(&[0x00, 0x00, 0x00, 0x02, 0x90, 0x00]) {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::Rechazado, "el lector Egis no borró"))
        }
    }
}

impl Sensor for Chip {
    const DONDE: Donde = Donde::Chip;

    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        if let Err(f) = e.reiniciar()
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        if !self.es_905() {
            // Los pedidos de control que hace el controlador de fábrica al abrir.
            e.control_entrada(32, 0x0000, 4, 16)?;
            e.control_entrada(32, 0x0000, 4, 40)?;
            e.estado_del_aparato()?;
            e.estado_del_aparato()?;
            e.control_entrada(82, 0x0000, 0, 8)?;
        }
        let r = self.pedir(e, VERSION).await?;
        let version = r.get(14..r.len().saturating_sub(2)).unwrap_or_default();
        if self.es_905() && !self.pedir(e, ABRIR_SESION).await?.ends_with(&BIEN) {
            return Err(mal("la apertura de sesión"));
        }
        Ok(Ficha {
            nombre: String::from("lector de huella Egis"),
            capacidad: self.lugares() as u16,
            detalle: format!("firmware {}", String::from_utf8_lossy(version)),
        })
    }

    async fn listar(&mut self, e: &Enlace) -> Result<Vec<Guardada>, Fallo> {
        Ok(self.ids(e).await?.iter().map(|i| guardada(i)).collect())
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        let ids = self.ids(e).await?;
        if ids.len() >= self.lugares() {
            return Err(Fallo::nuevo(Causa::Lleno, "el lector no tiene lugar para otra huella"));
        }
        let mut azar = [0u8; 4];
        azar_obtener(&mut azar).map_err(|x| Fallo::sistema("AzarObtener", x))?;
        let mut limpio = nombre.replace('#', "");
        while limpio.len() > LARGO_ID - 9 {
            limpio.pop();
        }
        let mut id = format!("{}#{:08x}", limpio, u32::from_le_bytes(azar)).into_bytes();
        id.resize(LARGO_ID, 0);
        // El ETU905 pregunta si el dedo ya está después de las tomas; los
        // demás, antes, con una pasada aparte.
        if !self.es_905() {
            self.pedir(e, REINICIAR_SENSOR).await?;
            self.pedir(e, INSCRIBIR).await?;
            self.esperar_dedo(e).await?;
            self.pedir(e, COMPROBAR_SENSOR).await?;
            if !self.comprobar(e, &ids).await?.ends_with(&NO_ESTA) {
                return Err(Fallo::nuevo(Causa::Rechazado, "ese dedo ya está inscrito"));
            }
        }
        self.pedir(e, EMPEZAR).await?;
        let total = self.tomas();
        let mut hechas = 0;
        let mut malas = 0;
        while hechas < total {
            self.pedir(e, REINICIAR_SENSOR).await?;
            self.pedir(e, CAPTURAR).await?;
            self.esperar_dedo(e).await?;
            let r = self.pedir(e, LEER_CAPTURA).await?;
            if r.get(10..14) == Some(&[0, 0, 0, 4]) && r.ends_with(&BIEN) {
                hechas += 1;
                malas = 0;
                e.suceso(SucesoHuella::Progreso { hechas, total });
                continue;
            }
            malas += 1;
            if malas >= INTENTOS {
                return Err(Fallo::nuevo(Causa::Rechazado, "el lector rechaza todas las tomas"));
            }
            let consejo = match () {
                () if r.get(10..14) == Some(&[0, 0, 0, 4]) && r.ends_with(&[0x64, 0x91]) => "centre el dedo en el lector",
                () if r.get(10..15) == Some(&[0, 0, 0, 2, 0x64]) => "limpie el lector y el dedo",
                () => "no se pudo leer el dedo",
            };
            e.suceso(SucesoHuella::Repetir(String::from(consejo)));
        }
        if self.es_905() && !self.pedir(e, DUPLICADA).await?.ends_with(&NO_ESTA) {
            return Err(Fallo::nuevo(Causa::Rechazado, "ese dedo ya está inscrito"));
        }
        self.pedir(e, GUARDAR_EMPEZAR).await?;
        let mut orden = if self.es_905() { [GUARDAR_905, &PARAMETROS_905[..]].concat() } else { GUARDAR.to_vec() };
        orden.extend_from_slice(&id);
        if self.es_905() {
            orden.resize(orden.len() + DATOS_905 - LARGO_ID, 0);
        }
        self.pedir(e, &orden).await?;
        self.pedir(e, REINICIAR_SENSOR).await?;
        // La respuesta al guardado no dice nada útil: se mira la lista.
        if !self.ids(e).await?.contains(&id) {
            return Err(Fallo::nuevo(Causa::Rechazado, "el lector no guardó la huella"));
        }
        Ok(guardada(&id))
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        let ids = self.ids(e).await?;
        self.pedir(e, REINICIAR_SENSOR).await?;
        self.pedir(e, IDENTIFICAR).await?;
        self.identificando = true;
        self.esperar_dedo(e).await?;
        self.pedir(e, COMPROBAR_SENSOR).await?;
        let r = self.comprobar(e, &ids).await?;
        let hallada = if r.ends_with(&BIEN) {
            let id = r.get(INICIO_HALLADA..INICIO_HALLADA + LARGO_ID).ok_or_else(|| mal("una identificación"))?;
            candidatas.iter().position(|c| c.datos == id)
        } else if r.ends_with(&NO_ESTA) {
            None
        } else {
            return Err(mal("una identificación"));
        };
        self.pedir(e, REINICIAR_SENSOR).await?;
        self.identificando = false;
        Ok(hallada)
    }

    async fn borrar(&mut self, e: &Enlace, g: &Guardada) -> Result<(), Fallo> {
        if g.datos.len() != LARGO_ID {
            return Err(Fallo::nuevo(Causa::Argumento, "esa huella no es de este lector"));
        }
        self.quitar(e, &[&g.datos]).await
    }

    async fn borrar_todas(&mut self, e: &Enlace, hay: &[Guardada]) -> Result<(), Fallo> {
        if hay.is_empty() {
            return Ok(());
        }
        let ids: Vec<&[u8]> = hay.iter().map(|g| g.datos.as_slice()).filter(|d| d.len() == LARGO_ID).collect();
        self.quitar(e, &ids).await
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        // La respuesta de lo cortado puede estar en camino.
        let _ = e.leer(RESPUESTAS, LARGO_RESPUESTA, 20).await;
        self.pedir(e, REINICIAR_SENSOR).await?;
        if self.es_905() && self.identificando {
            self.pedir(e, DEJAR_DE_IDENTIFICAR).await?;
            self.pedir(e, RESULTADO_DE_DEJAR).await?;
        }
        self.identificando = false;
        Ok(())
    }
}
