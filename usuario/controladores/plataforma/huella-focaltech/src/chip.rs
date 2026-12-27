//! El protocolo de FocalTech: paquetes `02 | largo (alto primero) | orden |
//! datos | comprobación` por bloques. El lector guarda, aparte de las
//! plantillas, una tabla que dice de quién es cada una.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::llamada::azar_obtener;
use controlador::buses::usb::TipoPunto;
use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use lector_huella::{Donde, Enlace, Ficha, Guardada, Sensor};

const PLAZO: u32 = 2000;
const HAY: usize = 10;
const LARGO_ID: usize = 32;
/// Cada fila de la tabla: el principio del identificador y el usuario.
const LARGO_PREFIJO: usize = 8;
const LARGO_USUARIO: usize = 64;
const LARGO_FILA: usize = LARGO_PREFIJO + LARGO_USUARIO;
const LARGO_TABLA: usize = HAY * LARGO_FILA;
const INTENTOS: u8 = 30;

const BIEN: u8 = 0x04;
const LLENO: u8 = 0x05;
const VACIO: u8 = 0x09;

const HAY_DEDO: u8 = 0x80;
const SOLTAR: u8 = 0x82;
const GUARDAR: u8 = 0xa3;
const TOMAS_PEDIDAS: u8 = 0xa5;
const CAPTURAR: u8 = 0xa6;
const BORRAR: u8 = 0xa8;
const EMPEZAR: u8 = 0xa9;
const COINCIDENCIA: u8 = 0xaa;
const LISTA: u8 = 0xab;
const TABLA: u8 = 0xaf;

const NOMBRE_FIJO: &str = "focaltech_moc_static_id";

fn paquete(orden: u8, datos: &[u8]) -> Vec<u8> {
    let mut v = vec![0x02];
    v.extend_from_slice(&(datos.len() as u16 + 1).to_be_bytes());
    v.push(orden);
    v.extend_from_slice(datos);
    let bcc = v[1..].iter().fold(0, |a, b| a ^ b);
    v.push(bcc);
    v
}

fn nombre_de(usuario: &[u8]) -> String {
    let fin = usuario.iter().position(|&b| b == 0).unwrap_or(usuario.len());
    String::from(String::from_utf8_lossy(&usuario[..fin]).split('#').next().unwrap_or_default())
}

pub struct Chip {
    dato: u64,
    salida: u8,
    entrada: u8,
    /// Tomas que pide un registro.
    tomas: u8,
}

impl Chip {
    pub fn nuevo(dato: u64) -> Chip {
        Chip { dato, salida: 0, entrada: 0, tomas: 0 }
    }

    /// Manda una orden; devuelve el código de la respuesta y sus datos.
    async fn pedir(&mut self, e: &Enlace, orden: u8, datos: &[u8], espera: usize) -> Result<(u8, Vec<u8>), Fallo> {
        let mal = || Fallo::protocolo(format!("el lector FocalTech contestó mal a la orden {:#04x}", orden));
        e.escribir(self.salida, &paquete(orden, datos))?;
        let r = e.leer(self.entrada, espera + 6, PLAZO).await?;
        let [0x02, alto, bajo, codigo, resto @ ..] = r.as_slice() else { return Err(mal()) };
        let largo = usize::from(u16::from_be_bytes([*alto, *bajo]));
        let cuerpo = largo.checked_sub(1).and_then(|n| resto.get(..n + 1)).ok_or_else(mal)?;
        let bcc = r[1..3 + largo].iter().fold(0, |a, b| a ^ b);
        if bcc != r[3 + largo] {
            return Err(mal());
        }
        Ok((*codigo, cuerpo[..largo - 1].to_vec()))
    }

    async fn exigir(&mut self, e: &Enlace, orden: u8, datos: &[u8], espera: usize) -> Result<Vec<u8>, Fallo> {
        match self.pedir(e, orden, datos, espera).await? {
            (BIEN, d) => Ok(d),
            (LLENO, _) => Err(Fallo::nuevo(Causa::Lleno, "el lector no tiene lugar para otra huella")),
            (c, _) => Err(Fallo::nuevo(Causa::Rechazado, format!("el lector FocalTech rechazó la orden {:#04x} ({:#04x})", orden, c))),
        }
    }

    /// La tabla de quién es cada huella.
    async fn tabla(&mut self, e: &Enlace) -> Result<Vec<u8>, Fallo> {
        let (codigo, mut d) = self.pedir(e, TABLA, &[0], LARGO_TABLA).await?;
        match codigo {
            BIEN if d.len() >= LARGO_TABLA => d.truncate(LARGO_TABLA),
            VACIO => d = vec![0; LARGO_TABLA],
            c => return Err(Fallo::protocolo(format!("el lector FocalTech no dio su tabla ({:#04x}, {} bytes)", c, d.len()))),
        }
        Ok(d)
    }

    async fn guardar_tabla(&mut self, e: &Enlace, tabla: &[u8]) -> Result<(), Fallo> {
        let mut d = vec![0x01];
        d.extend_from_slice(tabla);
        match self.pedir(e, TABLA, &d, 0).await? {
            (BIEN | VACIO, _) => Ok(()),
            (c, _) => Err(Fallo::protocolo(format!("el lector FocalTech no guardó su tabla ({:#04x})", c))),
        }
    }

    /// Los identificadores que el lector tiene activos.
    async fn activos(&mut self, e: &Enlace) -> Result<Vec<Vec<u8>>, Fallo> {
        let (codigo, d) = self.pedir(e, LISTA, &[], HAY + HAY * LARGO_ID).await?;
        match codigo {
            VACIO => Ok(Vec::new()),
            BIEN if d.len() >= HAY + HAY * LARGO_ID => {
                Ok((0..HAY).filter(|&i| d[i] != 0).map(|i| d[HAY + i * LARGO_ID..][..LARGO_ID].to_vec()).collect())
            }
            c => Err(Fallo::protocolo(format!("el lector FocalTech no dio su lista ({:#04x})", c))),
        }
    }

    async fn esperar_dedo(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.suceso(SucesoHuella::PonerDedo);
        loop {
            let (codigo, d) = self.pedir(e, HAY_DEDO, &[0x02], 1).await?;
            if codigo == BIEN && d.first() == Some(&1) {
                e.suceso(SucesoHuella::QuitarDedo);
                return Ok(());
            }
            e.pausa(50).await?;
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
        self.salida = e.punto(TipoPunto::Bulk, false)?;
        self.entrada = e.punto(TipoPunto::Bulk, true)?;
        let veces = self.exigir(e, TOMAS_PEDIDAS, &[], 1).await?;
        self.tomas = veces.first().map(|&n| n.saturating_add(1)).ok_or_else(|| Fallo::protocolo("el lector FocalTech no dijo cuántas tomas pide"))?;
        self.exigir(e, SOLTAR, &[0x78], 0).await?;
        Ok(Ficha {
            nombre: String::from("lector de huella FocalTech"),
            capacidad: HAY as u16,
            detalle: format!("{} tomas por registro", self.tomas),
        })
    }

    async fn listar(&mut self, e: &Enlace) -> Result<Vec<Guardada>, Fallo> {
        let tabla = self.tabla(e).await?;
        Ok(self
            .activos(e)
            .await?
            .into_iter()
            .map(|id| {
                let fila = tabla.chunks_exact(LARGO_FILA).find(|f| f[..LARGO_PREFIJO] == id[..LARGO_PREFIJO]);
                Guardada { nombre: fila.map(|f| nombre_de(&f[LARGO_PREFIJO..])).unwrap_or_default(), datos: id }
            })
            .collect())
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        let mut tabla = self.tabla(e).await?;
        let activos = self.activos(e).await?;
        // Las filas sin huella activa quedan libres.
        for fila in tabla.chunks_exact_mut(LARGO_FILA) {
            if !activos.iter().any(|id| id[..LARGO_PREFIJO] == fila[..LARGO_PREFIJO]) {
                fila.fill(0);
            }
        }
        let libre = tabla.chunks_exact(LARGO_FILA).position(|f| f.iter().all(|&b| b == 0));
        let libre = libre.ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el lector no tiene lugar para otra huella"))?;
        self.exigir(e, SOLTAR, &[0x78], 0).await?;
        let id = self.exigir(e, EMPEZAR, &[], LARGO_ID).await?;
        if id.len() < LARGO_ID || activos.iter().any(|a| a[..LARGO_PREFIJO] == id[..LARGO_PREFIJO]) {
            return Err(Fallo::protocolo("el lector FocalTech dio un identificador que no sirve"));
        }
        let id = id[..LARGO_ID].to_vec();
        let (mut hechas, mut malas) = (0, 0);
        while hechas < self.tomas {
            self.esperar_dedo(e).await?;
            let r = self.exigir(e, CAPTURAR, &[], 2).await?;
            if r.first() == Some(&0) {
                hechas += 1;
                e.suceso(SucesoHuella::Progreso { hechas, total: self.tomas });
            } else {
                malas += 1;
                if malas >= INTENTOS {
                    return Err(Fallo::nuevo(Causa::Rechazado, "el lector rechaza demasiadas tomas"));
                }
                e.suceso(SucesoHuella::Repetir(String::from("no se pudo leer bien: apoye el dedo de nuevo")));
            }
        }
        let usuario = if self.dato & crate::UNA_IDENTIDAD != 0 {
            String::from(NOMBRE_FIJO)
        } else {
            let mut azar = [0u8; 4];
            azar_obtener(&mut azar).map_err(|x| Fallo::sistema("AzarObtener", x))?;
            let mut limpio = nombre.replace('#', "");
            while limpio.len() > LARGO_USUARIO - 9 {
                limpio.pop();
            }
            format!("{}#{:08x}", limpio, u32::from_le_bytes(azar))
        };
        let fila = &mut tabla[libre * LARGO_FILA..][..LARGO_FILA];
        fila[..LARGO_PREFIJO].copy_from_slice(&id[..LARGO_PREFIJO]);
        fila[LARGO_PREFIJO..LARGO_PREFIJO + usuario.len()].copy_from_slice(usuario.as_bytes());
        self.guardar_tabla(e, &tabla).await?;
        match self.pedir(e, GUARDAR, &id, 0).await? {
            (BIEN | VACIO, _) => Ok(Guardada { nombre: nombre_de(usuario.as_bytes()), datos: id }),
            (c, _) => Err(Fallo::nuevo(Causa::Rechazado, format!("el lector FocalTech no guardó la huella ({:#04x})", c))),
        }
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        self.exigir(e, SOLTAR, &[0x78], 0).await?;
        self.esperar_dedo(e).await?;
        if self.exigir(e, CAPTURAR, &[], 2).await?.first() != Some(&0) {
            return Ok(None);
        }
        let (codigo, id) = self.pedir(e, COINCIDENCIA, &[], LARGO_ID).await?;
        if codigo != BIEN {
            return Ok(None);
        }
        Ok(id.get(..LARGO_ID).and_then(|id| candidatas.iter().position(|c| c.datos == id)))
    }

    async fn borrar(&mut self, e: &Enlace, g: &Guardada) -> Result<(), Fallo> {
        if g.datos.len() != LARGO_ID {
            return Err(Fallo::nuevo(Causa::Argumento, "esa huella no es de este lector"));
        }
        let mut tabla = self.tabla(e).await?;
        match self.pedir(e, BORRAR, &g.datos, 0).await? {
            (BIEN | VACIO, _) => {}
            (c, _) => return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector FocalTech no borró ({:#04x})", c))),
        }
        for fila in tabla.chunks_exact_mut(LARGO_FILA) {
            if fila[..LARGO_PREFIJO] == g.datos[..LARGO_PREFIJO] {
                fila.fill(0);
            }
        }
        self.guardar_tabla(e, &tabla).await
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        // La respuesta de lo cortado puede estar en camino.
        let _ = e.leer(self.entrada, LARGO_TABLA + 6, 20).await;
        self.exigir(e, SOLTAR, &[0x78], 0).await.map(drop)
    }
}
