//! Los de ELAN que comparan en el chip. Órdenes por bulk; las que esperan el
//! dedo contestan por un punto aparte.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::llamada::azar_obtener;
use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use lector_huella::{Donde, Enlace, Ficha, Guardada, Sensor};

const ORDENES: u8 = 0x01;
const RESPUESTAS: u8 = 0x83;
/// Por aquí contestan las órdenes que esperan el dedo.
const DEL_DEDO: u8 = 0x84;
const PLAZO: u32 = 5000;

/// Lugares de huella del chip.
const LUGARES: u8 = 10;
const LARGO_USUARIO: usize = 92;
/// `[uuid 2, largo, usuario]`.
const LARGO_DATOS_USUARIO: usize = LARGO_USUARIO + 3;
/// Largo de las órdenes que llevan usuario.
const LARGO_ORDEN: usize = 128;

const SIN_COINCIDENCIA: u8 = 0xfd;
const SUCIO: u8 = 0xfb;
const POCA_AREA: u8 = 0xfe;
const INTENTOS: u8 = 24;

pub struct Chip {
    tomas: u8,
}

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(format!("el lector ELAN contestó mal a {}", que))
}

fn consejo(codigo: u8) -> String {
    String::from(match codigo {
        0x41..=0x44 => "centre el dedo en el lector",
        SUCIO => "limpie el lector y el dedo",
        POCA_AREA => "apoye más dedo",
        _ => "la toma no sirvió",
    })
}

fn datos_usuario(uuid: [u8; 2], usuario: &[u8]) -> Vec<u8> {
    let u = &usuario[..usuario.len().min(LARGO_USUARIO)];
    let mut v = vec![uuid[0], uuid[1], u.len() as u8];
    v.extend_from_slice(u);
    v.resize(LARGO_DATOS_USUARIO, 0);
    v
}

/// Una respuesta `[0x43, estado, uuid 2, largo, usuario]`.
fn leer_usuario(r: &[u8]) -> Result<Guardada, Fallo> {
    let [0x43, 0, u0, u1, largo, resto @ ..] = r else { return Err(mal("el pedido de una huella")) };
    let usuario = resto.get(..usize::from(*largo)).ok_or_else(|| mal("el pedido de una huella: cortada"))?;
    let texto = String::from_utf8_lossy(usuario);
    let nombre = String::from(texto.split('#').next().unwrap_or_default().trim_end_matches('\0'));
    let mut datos = vec![*u0, *u1];
    datos.extend_from_slice(usuario);
    Ok(Guardada { nombre, datos })
}

impl Chip {
    pub fn nuevo(tomas: u8) -> Chip {
        Chip { tomas: tomas.max(1) }
    }

    /// Una orden corta: la respuesta, de hasta `largo` bytes.
    async fn pedir(&mut self, e: &Enlace, orden: &[u8], largo: usize) -> Result<Vec<u8>, Fallo> {
        e.escribir(ORDENES, orden)?;
        e.leer(RESPUESTAS, largo, PLAZO).await
    }

    /// Una orden que contesta `[0x40, estado]`.
    async fn estado(&mut self, e: &Enlace, orden: &[u8], que: &str) -> Result<u8, Fallo> {
        match self.pedir(e, orden, 2).await?.as_slice() {
            [0x40, s, ..] => Ok(*s),
            _ => Err(mal(que)),
        }
    }

    /// Una orden que espera el dedo y contesta `[_, estado]`.
    async fn del_dedo(&mut self, e: &Enlace, orden: &[u8]) -> Result<u8, Fallo> {
        e.escribir(ORDENES, orden)?;
        let r = e.leer(DEL_DEDO, 2, 0).await?;
        r.get(1).copied().ok_or_else(|| mal("una lectura del dedo"))
    }

    async fn modo(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let r = self.pedir(e, &[0x40, 0xff, 0x14, 0x03], 2).await?;
        match r.as_slice() {
            [] | [0x40, ..] | [_, 0, ..] => Ok(()),
            _ => Err(mal("el modo del sensor")),
        }
    }

    async fn cuantas(&mut self, e: &Enlace) -> Result<u8, Fallo> {
        self.estado(e, &[0x40, 0xff, 0x04], "la cantidad de huellas").await
    }

    async fn lugar(&mut self, e: &Enlace, i: u8) -> Result<Vec<u8>, Fallo> {
        self.pedir(e, &[0x43, 0x21, i], 97).await
    }

    fn con_usuario(codigo: u8, desde: usize, datos: &[u8]) -> Vec<u8> {
        let mut o = vec![0u8; LARGO_ORDEN];
        o[..3].copy_from_slice(&[0x40, 0xff, codigo]);
        o[desde..desde + datos.len()].copy_from_slice(datos);
        o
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
        let mut listo = false;
        for _ in 0..500 {
            if self.pedir(e, &[0x40, 0xff, 0x00], 2).await?.get(1) == Some(&0x03) {
                listo = true;
                break;
            }
            e.pausa(5).await?;
        }
        if !listo {
            return Err(Fallo::plazo("el sensor ELAN no terminó de calibrarse"));
        }
        self.modo(e).await?;
        let v = self.pedir(e, &[0x40, 0x19], 2).await?;
        let [a, b] = v.as_slice() else { return Err(mal("la versión")) };
        Ok(Ficha {
            nombre: String::from("lector de huella ELAN"),
            capacidad: u16::from(LUGARES),
            detalle: format!("firmware {:x}", u16::from_be_bytes([*a, *b])),
        })
    }

    async fn listar(&mut self, e: &Enlace) -> Result<Vec<Guardada>, Fallo> {
        let n = self.cuantas(e).await?;
        let mut v = Vec::new();
        for i in 0..LUGARES {
            if v.len() >= usize::from(n) {
                break;
            }
            let r = self.lugar(e, i).await?;
            // Un lugar vacío.
            if r.get(1) == Some(&POCA_AREA) {
                continue;
            }
            v.push(leer_usuario(&r)?);
        }
        Ok(v)
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        let mut azar = [0u8; 4];
        azar_obtener(&mut azar).map_err(|x| Fallo::sistema("AzarObtener", x))?;
        let mut limpio = nombre.replace('#', "");
        while limpio.len() > LARGO_USUARIO - 9 {
            limpio.pop();
        }
        let usuario = format!("{}#{:08x}", limpio, u32::from_le_bytes(azar));
        let datos = datos_usuario([0, 0], usuario.as_bytes());
        let cuantas = self.cuantas(e).await?;
        let mut o = vec![0x40, 0xff, 0x22];
        o.extend_from_slice(&datos);
        let repetida = self.estado(e, &o, "la comprobación de inscripción").await?;
        if cuantas >= LUGARES && repetida == 0 {
            return Err(Fallo::nuevo(Causa::Lleno, "el lector no tiene lugar para otra huella"));
        }
        let mut hechas = 0u8;
        let mut malas = 0u8;
        while hechas < self.tomas {
            e.suceso(SucesoHuella::PonerDedo);
            let s = self.del_dedo(e, &[0x40, 0xff, 0x01, cuantas, self.tomas, hechas, 0]).await?;
            e.suceso(SucesoHuella::QuitarDedo);
            if s == 0 {
                hechas += 1;
                malas = 0;
                e.suceso(SucesoHuella::Progreso { hechas, total: self.tomas });
            } else {
                malas += 1;
                if malas >= INTENTOS {
                    return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector rechaza las tomas: {:#04x}", s)));
                }
                e.suceso(SucesoHuella::Repetir(consejo(s)));
            }
        }
        // Los dos primeros bytes de datos van en 3 y 4.
        let o = Chip::con_usuario(0x11, 5, &datos);
        let r = self.pedir(e, &o, 2).await?;
        if let [a, b, ..] = r.as_slice()
            && *a != 0x40
            && *b != 0
        {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector no guardó la huella: {:#04x}", b)));
        }
        let mut g = vec![0, 0];
        g.extend_from_slice(usuario.as_bytes());
        Ok(Guardada { nombre: limpio, datos: g })
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        for _ in 0..5 {
            self.modo(e).await?;
            e.suceso(SucesoHuella::PonerDedo);
            let s = self.del_dedo(e, &[0x40, 0xff, 0x73, 0, 0]).await?;
            e.suceso(SucesoHuella::QuitarDedo);
            match s {
                SIN_COINCIDENCIA => return Ok(None),
                n if n < LUGARES => {
                    let r = self.lugar(e, n).await?;
                    let g = leer_usuario(&r)?;
                    return Ok(candidatas.iter().position(|c| c.datos == g.datos));
                }
                n => e.suceso(SucesoHuella::Repetir(consejo(n))),
            }
        }
        Err(Fallo::nuevo(Causa::Rechazado, "cinco lecturas seguidas no sirvieron"))
    }

    async fn borrar(&mut self, e: &Enlace, g: &Guardada) -> Result<(), Fallo> {
        let [u0, u1, usuario @ ..] = g.datos.as_slice() else {
            return Err(Fallo::nuevo(Causa::Argumento, "esa huella no es de este lector"));
        };
        let o = Chip::con_usuario(0x13, 3, &datos_usuario([*u0, *u1], usuario));
        match self.estado(e, &o, "el borrado").await? {
            0 => Ok(()),
            s => Err(Fallo::nuevo(Causa::Rechazado, format!("el lector no borró la huella: {:#04x}", s))),
        }
    }

    async fn borrar_todas(&mut self, e: &Enlace, _hay: &[Guardada]) -> Result<(), Fallo> {
        match self.estado(e, &[0x40, 0xff, 0x98], "el borrado de todas").await? {
            0 => Ok(()),
            s => Err(Fallo::nuevo(Causa::Rechazado, format!("el lector no borró sus huellas: {:#04x}", s))),
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.escribir(ORDENES, &[0x40, 0xff, 0x02])
    }
}
