//! El sensor de deslizar de UPEK: registros por control y la imagen en
//! paquetes de 64 bytes, `secuencia | 62 bytes`.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::tablas::*;

const DATOS: u8 = 0x81;
const AVISO: u8 = 0x83;
const PEDIDO: u8 = 0x0c;
const TANDA: usize = 4096;
const PAQUETE: usize = 64;
const CARGA: usize = PAQUETE - 2;
const SECUENCIAS: u16 = 16384;
const LINEAS_MAXIMAS: usize = 2048;
const LINEAS_MINIMAS: usize = 64;
/// Varianza sobre la que una línea tiene dedo.
const VARIANZA_VACIA: u32 = 250;
const CON_DEDO_SEGUIDAS: usize = 32;
const VACIAS_SEGUIDAS: usize = 100;
/// Diferencia cuadrática media bajo la que una línea repite la anterior.
const IGUAL: u32 = 13;

type Tabla = &'static [(u8, u8)];

pub struct Modelo {
    /// El 147e:2016, con sus lecturas y escrituras de más.
    es_2016: bool,
    ancho: usize,
    /// Si avisa solo cuando se apoya el dedo.
    avisa: bool,
    inicio: &'static [Tabla],
    captura: &'static [Tabla],
    fin: Tabla,
}

pub const DE_2016: Modelo = Modelo {
    es_2016: true,
    ancho: 288,
    avisa: true,
    inicio: &[INITSM_2016_WRITEV_1],
    captura: &[CAPSM_2016_WRITEV],
    fin: DEINITSM_2016_WRITEV,
};
pub const DE_1000: Modelo = Modelo {
    es_2016: false,
    ancho: 288,
    avisa: true,
    inicio: &[INITSM_1000_WRITEV_1],
    captura: &[CAPSM_1000_WRITEV],
    fin: DEINITSM_1000_WRITEV,
};
pub const DE_1001: Modelo = Modelo {
    es_2016: false,
    ancho: 216,
    avisa: false,
    inicio: &[
        INITSM_1001_WRITEV_1, INITSM_1001_WRITEV_2, INITSM_1001_WRITEV_3, INITSM_1001_WRITEV_4, INITSM_1001_WRITEV_5,
    ],
    captura: &[
        CAPSM_1001_WRITEV_1, CAPSM_1001_WRITEV_2, CAPSM_1001_WRITEV_3, CAPSM_1001_WRITEV_4, CAPSM_1001_WRITEV_5,
    ],
    fin: DEINITSM_1001_WRITEV,
};

fn varianza(l: &[u8]) -> u32 {
    let n = l.len().max(1) as u32;
    let media = l.iter().map(|&p| u32::from(p)).sum::<u32>() / n;
    l.iter().map(|&p| u32::from(p).abs_diff(media).pow(2)).sum::<u32>() / n
}

fn diferencia(a: &[u8], b: &[u8]) -> u32 {
    a.iter().zip(b).map(|(&x, &y)| u32::from(x.abs_diff(y)).pow(2)).sum::<u32>() / a.len().max(1) as u32
}

pub struct Solo {
    modelo: &'static Modelo,
}

impl Solo {
    pub fn nuevo(modelo: &'static Modelo) -> Solo {
        Solo { modelo }
    }

    fn escribir(e: &Enlace, registro: u8, valor: u8) -> Result<(), Fallo> {
        e.control_salida(PEDIDO, 0, u16::from(registro), &[valor])
    }

    fn leer(e: &Enlace, registro: u8) -> Result<u8, Fallo> {
        let r = e.control_entrada(PEDIDO, 0, u16::from(registro), 8)?;
        r.first().copied().ok_or_else(|| Fallo::protocolo("el lector UPEK no devolvió el registro"))
    }

    fn tabla(e: &Enlace, t: Tabla) -> Result<(), Fallo> {
        t.iter().try_for_each(|&(r, v)| Self::escribir(e, r, v))
    }

    /// Cambia un registro según lo que tiene.
    fn ajustar(e: &Enlace, registro: u8, f: impl Fn(u8) -> u8) -> Result<(), Fallo> {
        Self::escribir(e, registro, f(Self::leer(e, registro)?))
    }

    /// Deja el sensor esperando un dedo.
    fn armar_aviso(&mut self, e: &Enlace) -> Result<(), Fallo> {
        if self.modelo.es_2016 {
            Self::tabla(e, AWFSM_2016_WRITEV_1)?;
            Self::ajustar(e, 0x01, |v| if v != 0xc6 { 0x46 } else { 0xc6 })?;
            Self::tabla(e, AWFSM_2016_WRITEV_2)?;
            Self::ajustar(e, 0x13, |v| if v != 0x45 { 0x05 } else { 0x45 })?;
            Self::tabla(e, AWFSM_2016_WRITEV_3)?;
            Self::ajustar(e, 0x07, |v| v)?;
            Self::tabla(e, AWFSM_2016_WRITEV_4)
        } else {
            Self::tabla(e, AWFSM_1000_WRITEV_1)?;
            Self::tabla(e, AWFSM_1000_WRITEV_2)
        }
    }

    /// Las líneas de una pasada.
    async fn pasada(&mut self, e: &Enlace) -> Result<Vec<Vec<u8>>, Fallo> {
        let ancho = self.modelo.ancho;
        // Lo recibido y sin repartir en líneas, y la línea anterior.
        let mut suelto: Vec<u8> = Vec::new();
        let mut anterior: Vec<u8> = alloc::vec![0xcc; ancho];
        let mut lineas: Vec<Vec<u8>> = Vec::new();
        let mut esperada = 0u16;
        // El que avisa ya vio el dedo; el otro lo busca en las líneas.
        let (mut dedo, mut llenas, mut vacias) = (self.modelo.avisa, 0usize, 0usize);
        loop {
            let d = match e.leer(DATOS, TANDA, 2000).await {
                Ok(d) => d,
                Err(f) if f.causa == Causa::PlazoVencido && lineas.len() >= LINEAS_MINIMAS => return Ok(lineas),
                Err(f) if f.causa == Causa::PlazoVencido && !dedo => continue,
                Err(f) => return Err(f),
            };
            if d.len() % PAQUETE != 0 {
                return Err(Fallo::protocolo("el lector UPEK mandó un paquete partido"));
            }
            for p in d.chunks_exact(PAQUETE) {
                let secuencia = u16::from_be_bytes([p[0], p[1]]) % SECUENCIAS;
                let perdidos = usize::from((secuencia + SECUENCIAS - esperada) % SECUENCIAS);
                esperada = (secuencia + 1) % SECUENCIAS;
                // Lo perdido se rellena con la línea anterior.
                for i in 0..perdidos.min(LINEAS_MAXIMAS) * CARGA {
                    suelto.push(anterior[(suelto.len() + i) % ancho]);
                }
                suelto.extend_from_slice(&p[2..]);
                while suelto.len() >= ancho {
                    let l: Vec<u8> = suelto.drain(..ancho).collect();
                    let con_dedo = varianza(&l) > VARIANZA_VACIA;
                    if !dedo {
                        llenas = if con_dedo { llenas + 1 } else { 0 };
                        dedo = llenas > CON_DEDO_SEGUIDAS;
                    } else {
                        vacias = if con_dedo { 0 } else { vacias + 1 };
                        if vacias > VACIAS_SEGUIDAS {
                            return Ok(lineas);
                        }
                    }
                    if lineas.last().is_none_or(|u| diferencia(u, &l) >= IGUAL) {
                        // Antes del dedo solo se guarda la primera.
                        if dedo || lineas.is_empty() {
                            lineas.push(l.clone());
                        }
                        if lineas.len() >= LINEAS_MAXIMAS {
                            return Ok(lineas);
                        }
                    }
                    anterior = l;
                }
            }
        }
    }

    /// El sensor entrega las columnas corridas dos puntos, y las pares van dos
    /// líneas adelantadas.
    fn enderezar(&self, lineas: &[Vec<u8>]) -> Imagen {
        let ancho = self.modelo.ancho;
        let mut puntos = Vec::with_capacity(ancho * lineas.len());
        for (i, l) in lineas.iter().enumerate() {
            let adelante = lineas.get(i + 2).unwrap_or(l);
            for x in 0..ancho {
                let desde = if x < ancho - 2 { x + 2 } else { x - (ancho - 2) };
                puntos.push(if x % 2 == 0 { adelante[desde] } else { l[desde] });
            }
        }
        Imagen::nueva(ancho, lineas.len(), puntos)
    }
}

impl SensorImagen for Solo {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        for t in self.modelo.inicio {
            Self::tabla(e, t)?;
        }
        if self.modelo.es_2016 {
            Self::ajustar(e, 0x09, |v| v & !0x08)?;
            Self::ajustar(e, 0x13, |v| v & !0x10)?;
            Self::escribir(e, 0x04, 0)?;
            Self::escribir(e, 0x05, 0)?;
        }
        Ok(Ficha { nombre: String::from("lector de huella UPEK (deslizar)"), capacidad: 0, detalle: String::new() })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            if self.modelo.avisa {
                self.armar_aviso(e)?;
                e.leer(AVISO, 4, 0).await?;
            }
            if self.modelo.es_2016 {
                Self::escribir(e, 0x15, 0x20)?;
                Self::escribir(e, 0x30, 0xe0)?;
            }
            for t in self.modelo.captura {
                Self::tabla(e, t)?;
            }
            let lineas = self.pasada(e).await?;
            Self::tabla(e, self.modelo.fin)?;
            if lineas.len() >= LINEAS_MINIMAS {
                return Ok(self.enderezar(&lineas));
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            e.suceso(SucesoHuella::PonerDedo);
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        Self::tabla(e, self.modelo.fin)?;
        let _ = e.leer(DATOS, TANDA, 100).await;
        Ok(())
    }
}
