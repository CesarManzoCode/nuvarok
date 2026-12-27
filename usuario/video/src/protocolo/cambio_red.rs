//! Un cambio de varias pantallas como palabras, para `CAMBIAR`. Son los mismos
//! `CambioPantalla` de la familia, con números de superficie del servicio donde
//! ella lleva los de búfer; los opcionales, con un 0 o un 1 delante, y las
//! listas con su largo.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::{
    CambioPantalla, CambioPlano, ClasePlano, Codificacion, Colorimetria, EnPantalla, Encender, EstadoPlano, FormaCursor, Gama,
    Giro, MetadatosHdr, MezclaPlano, Modo, Senal, Transferencia, Zona2d,
};

use super::ModoRed;

/// Pantallas, planos por pantalla y entradas de gama que caben en un mensaje.
const MAX_PANTALLAS: usize = 32;
const MAX_PLANOS: usize = 32;
const MAX_GAMA: usize = 4096;
const MAX_MONITOR: usize = 32 * 1024;

/// Lo que cambia en una pantalla de una gráfica.
#[derive(Clone, Debug)]
pub struct EnGrafica {
    pub grafica: u32,
    pub cambio: CambioPantalla,
}

struct Escritor(Vec<u32>);

impl Escritor {
    fn u(&mut self, v: u32) {
        self.0.push(v);
    }
    fn i64(&mut self, v: i64) {
        self.u(v as u64 as u32);
        self.u((v as u64 >> 32) as u32);
    }
    fn par(&mut self, (a, b): (u16, u16)) {
        self.u(u32::from(a) | u32::from(b) << 16);
    }
    fn opcional<T>(&mut self, v: &Option<T>, escribir: impl FnOnce(&mut Escritor, &T)) {
        self.u(u32::from(v.is_some()));
        if let Some(v) = v {
            escribir(self, v);
        }
    }
    fn modo(&mut self, m: &Modo) {
        let r = ModoRed::from(m);
        for v in [
            r.ancho, r.alto, r.reloj_khz, r.h_total, r.h_sinc_inicio, r.h_sinc_fin, r.v_total, r.v_sinc_inicio, r.v_sinc_fin,
            r.banderas, r.vic,
        ] {
            self.u(v);
        }
    }
    fn colorimetria(&mut self, c: Colorimetria) {
        self.u(match c {
            Colorimetria::Normal => 0,
            Colorimetria::Bt601 => 1,
            Colorimetria::Bt709 => 2,
            Colorimetria::Bt2020 => 3,
            Colorimetria::DciP3 => 4,
        });
    }
    fn encender(&mut self, e: &Encender) {
        self.modo(&e.modo);
        self.opcional(&e.monitor, |s, m| {
            s.u(m.len() as u32);
            for trozo in m.chunks(4) {
                let mut p = [0u8; 4];
                p[..trozo.len()].copy_from_slice(trozo);
                s.u(u32::from_le_bytes(p));
            }
        });
        self.u(u32::from(e.bits));
        self.u(match e.codificacion {
            Codificacion::Automatica => 0,
            Codificacion::Rgb => 1,
            Codificacion::Ycc444 => 2,
            Codificacion::Ycc422 => 3,
            Codificacion::Ycc420 => 4,
        });
        self.colorimetria(e.colorimetria);
        self.opcional(&e.hdr, |s, h| {
            s.u(match h.transferencia {
                Transferencia::Pq => 0,
                Transferencia::Hlg => 1,
            });
            h.primarios.iter().for_each(|&p| s.par(p));
            s.par(h.blanco);
            s.par((h.luminancia_maxima, h.luminancia_minima));
            s.par((h.maximo_contenido, h.maximo_promedio));
        });
    }
    fn plano(&mut self, p: &CambioPlano) {
        self.u(match p.plano {
            ClasePlano::Primario => 0,
            ClasePlano::Superpuesto(n) => u32::from(n) + 1,
        });
        self.opcional(&p.estado, |s, e| {
            s.u(e.bufer);
            s.opcional(&e.origen, |s, z| [z.x, z.y, z.ancho, z.alto].into_iter().for_each(|v| s.u(v)));
            s.opcional(&e.destino, |s, z| [z.x as u32, z.y as u32, z.ancho, z.alto].into_iter().for_each(|v| s.u(v)));
            s.u(u32::from(e.alfa));
            s.u(match e.mezcla {
                MezclaPlano::Ignorar => 0,
                MezclaPlano::Premultiplicada => 1,
                MezclaPlano::Recta => 2,
            });
            s.u(match e.giro {
                Giro::Ninguno => 0,
                Giro::Grados90 => 1,
                Giro::Grados180 => 2,
                Giro::Grados270 => 3,
            });
            s.colorimetria(e.colorimetria);
            s.u(u32::from(e.rango_completo));
        });
    }
}

pub fn codificar(cambios: &[EnGrafica]) -> Vec<u32> {
    let mut s = Escritor(Vec::new());
    s.u(cambios.len() as u32);
    for EnGrafica { grafica, cambio } in cambios {
        s.u(*grafica);
        s.u(cambio.conector);
        s.opcional(&cambio.senal, |s, senal| match senal {
            Senal::Apagar => s.u(0),
            Senal::Encender(e) => {
                s.u(1);
                s.encender(e);
            }
        });
        s.u(cambio.planos.len() as u32);
        cambio.planos.iter().for_each(|p| s.plano(p));
        s.opcional(&cambio.cursor, |s, c| {
            s.opcional(c, |s, f| [f.bufer, f.punta.0, f.punta.1].into_iter().for_each(|v| s.u(v)));
        });
        s.opcional(&cambio.gama, |s, g| {
            s.opcional(g, |s, g| {
                s.u(g.rojo.len() as u32);
                for lista in [&g.rojo, &g.verde, &g.azul] {
                    // Una lista más corta que la del rojo se completa con ceros.
                    (0..g.rojo.len()).for_each(|i| s.u(u32::from(lista.get(i).copied().unwrap_or(0))));
                }
            });
        });
        s.opcional(&cambio.matriz, |s, m| s.opcional(m, |s, m| m.iter().for_each(|&v| s.i64(v))));
        s.opcional(&cambio.variable, |s, &v| s.u(u32::from(v)));
    }
    s.0
}

type R<T> = Result<T, String>;

struct Lector<'a> {
    palabras: &'a [u32],
    en: usize,
}

impl Lector<'_> {
    fn u(&mut self) -> R<u32> {
        let v = self.palabras.get(self.en).copied().ok_or_else(|| format!("el cambio se corta en la palabra {}", self.en))?;
        self.en += 1;
        Ok(v)
    }
    fn chico<T: TryFrom<u32>>(&mut self, que: &str) -> R<T> {
        let v = self.u()?;
        T::try_from(v).map_err(|_| format!("{} = {} no vale", que, v))
    }
    fn si(&mut self, que: &str) -> R<bool> {
        match self.u()? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(format!("{} = {}: es 0 o 1", que, v)),
        }
    }
    fn i64(&mut self) -> R<i64> {
        let bajo = u64::from(self.u()?);
        Ok((bajo | u64::from(self.u()?) << 32) as i64)
    }
    fn par(&mut self) -> R<(u16, u16)> {
        let v = self.u()?;
        Ok((v as u16, (v >> 16) as u16))
    }
    fn largo(&mut self, que: &str, maximo: usize) -> R<usize> {
        let n = self.u()? as usize;
        if n > maximo { Err(format!("{} {}: caben {}", n, que, maximo)) } else { Ok(n) }
    }
    fn opcional<T>(&mut self, que: &str, leer: impl FnOnce(&mut Self) -> R<T>) -> R<Option<T>> {
        if self.si(que)? { leer(self).map(Some) } else { Ok(None) }
    }
    fn modo(&mut self) -> R<Modo> {
        let r = ModoRed {
            ancho: self.u()?,
            alto: self.u()?,
            reloj_khz: self.u()?,
            h_total: self.u()?,
            h_sinc_inicio: self.u()?,
            h_sinc_fin: self.u()?,
            v_total: self.u()?,
            v_sinc_inicio: self.u()?,
            v_sinc_fin: self.u()?,
            banderas: self.u()?,
            vic: self.u()?,
            _relleno: 0,
        };
        Ok(Modo::from(&r))
    }
    fn colorimetria(&mut self) -> R<Colorimetria> {
        Ok(match self.u()? {
            0 => Colorimetria::Normal,
            1 => Colorimetria::Bt601,
            2 => Colorimetria::Bt709,
            3 => Colorimetria::Bt2020,
            4 => Colorimetria::DciP3,
            v => return Err(format!("colorimetría {} desconocida", v)),
        })
    }
    fn encender(&mut self) -> R<Encender> {
        Ok(Encender {
            modo: self.modo()?,
            monitor: self.opcional("monitor", |l| {
                let n = l.largo("bytes de monitor", MAX_MONITOR)?;
                let mut bytes = Vec::with_capacity(n.next_multiple_of(4));
                for _ in 0..n.div_ceil(4) {
                    bytes.extend_from_slice(&l.u()?.to_le_bytes());
                }
                bytes.truncate(n);
                Ok(bytes)
            })?,
            bits: self.chico("bits por color")?,
            codificacion: match self.u()? {
                0 => Codificacion::Automatica,
                1 => Codificacion::Rgb,
                2 => Codificacion::Ycc444,
                3 => Codificacion::Ycc422,
                4 => Codificacion::Ycc420,
                v => return Err(format!("codificación {} desconocida", v)),
            },
            colorimetria: self.colorimetria()?,
            hdr: self.opcional("HDR", |l| {
                let transferencia = match l.u()? {
                    0 => Transferencia::Pq,
                    1 => Transferencia::Hlg,
                    v => return Err(format!("transferencia {} desconocida", v)),
                };
                let primarios = [l.par()?, l.par()?, l.par()?];
                let blanco = l.par()?;
                let (luminancia_maxima, luminancia_minima) = l.par()?;
                let (maximo_contenido, maximo_promedio) = l.par()?;
                Ok(MetadatosHdr {
                    transferencia,
                    primarios,
                    blanco,
                    luminancia_maxima,
                    luminancia_minima,
                    maximo_contenido,
                    maximo_promedio,
                })
            })?,
        })
    }
    fn plano(&mut self) -> R<CambioPlano> {
        let plano = match self.u()? {
            0 => ClasePlano::Primario,
            n => ClasePlano::Superpuesto(u8::try_from(n - 1).map_err(|_| format!("plano {} desconocido", n))?),
        };
        let estado = self.opcional("plano", |l| {
            Ok(EstadoPlano {
                bufer: l.u()?,
                origen: l.opcional("origen", |l| Ok(Zona2d { x: l.u()?, y: l.u()?, ancho: l.u()?, alto: l.u()? }))?,
                destino: l.opcional("destino", |l| {
                    Ok(EnPantalla { x: l.u()? as i32, y: l.u()? as i32, ancho: l.u()?, alto: l.u()? })
                })?,
                alfa: l.chico("alfa")?,
                mezcla: match l.u()? {
                    0 => MezclaPlano::Ignorar,
                    1 => MezclaPlano::Premultiplicada,
                    2 => MezclaPlano::Recta,
                    v => return Err(format!("mezcla {} desconocida", v)),
                },
                giro: match l.u()? {
                    0 => Giro::Ninguno,
                    1 => Giro::Grados90,
                    2 => Giro::Grados180,
                    3 => Giro::Grados270,
                    v => return Err(format!("giro {} desconocido", v)),
                },
                colorimetria: l.colorimetria()?,
                rango_completo: l.si("rango completo")?,
            })
        })?;
        Ok(CambioPlano { plano, estado })
    }
}

/// Lee un cambio. No se fía de nada; que las superficies y conectores existan
/// lo mira el servicio.
pub fn decodificar(palabras: &[u32]) -> R<Vec<EnGrafica>> {
    let mut l = Lector { palabras, en: 0 };
    let cuantas = l.largo("pantallas", MAX_PANTALLAS)?;
    let mut lista = Vec::with_capacity(cuantas);
    for _ in 0..cuantas {
        let grafica = l.u()?;
        let mut cambio = CambioPantalla::de(l.u()?);
        cambio.senal = l.opcional("señal", |l| {
            Ok(if l.si("encender")? { Senal::Encender(Box::new(l.encender()?)) } else { Senal::Apagar })
        })?;
        for _ in 0..l.largo("planos", MAX_PLANOS)? {
            cambio.planos.push(l.plano()?);
        }
        cambio.cursor = l.opcional("puntero", |l| {
            l.opcional("forma del puntero", |l| Ok(FormaCursor { bufer: l.u()?, punta: (l.u()?, l.u()?) }))
        })?;
        cambio.gama = l.opcional("gama", |l| {
            l.opcional("curvas", |l| {
                let n = l.largo("entradas de gama", MAX_GAMA)?;
                let mut color = || -> R<Vec<u16>> { (0..n).map(|_| l.chico("entrada de gama")).collect() };
                Ok(Gama { rojo: color()?, verde: color()?, azul: color()? })
            })
        })?;
        cambio.matriz = l.opcional("matriz", |l| {
            l.opcional("coeficientes", |l| {
                let mut m = [0i64; 9];
                for v in &mut m {
                    *v = l.i64()?;
                }
                Ok(m)
            })
        })?;
        cambio.variable = l.opcional("frecuencia variable", |l| l.si("frecuencia variable"))?;
        lista.push(EnGrafica { grafica, cambio });
    }
    if l.en != palabras.len() {
        return Err(format!("sobran {} palabras en el cambio", palabras.len() - l.en));
    }
    Ok(lista)
}
