//! Lo que se quiere ver en cada pantalla, ya revisado: con qué señal, qué
//! planos, puntero, curva y colores.

use alloc::format;
use alloc::rc::Rc;

use controlador::familias::video::{Codificacion, Colorimetria, EnPantalla, Encender, Gama, MetadatosHdr, MezclaPlano, Modo, Transferencia, Zona2d};
use controlador::{Causa, Fallo};
use pantalla::edid::Edid;

use crate::imagen::compresion::Compresion;
use crate::imagen::curva::Salida;
use crate::imagen::frl::Frl;
use crate::imagen::ventana::{Escala, Imagen};
use crate::memoria::BuferVideo;

/// Una imagen y lo que la mantiene viva; la del firmware no es de nadie.
#[derive(Clone)]
pub struct Fuente {
    pub imagen: Imagen,
    pub sosten: Option<Rc<BuferVideo>>,
}

#[derive(Clone)]
pub struct Plano {
    pub fuente: Fuente,
    pub origen: Zona2d,
    pub destino: EnPantalla,
    pub alfa: u8,
    pub mezcla: MezclaPlano,
    pub completo: bool,
    pub colorimetria: Colorimetria,
    /// Girado 180°.
    pub volteado: bool,
}

impl Plano {
    pub fn escala(&self) -> Escala {
        Escala::de((self.origen.ancho, self.origen.alto), (self.destino.ancho, self.destino.alto))
    }
}

/// Una señal elegida: todo lo que hace falta para encender.
pub struct Eleccion {
    pub modo: Modo,
    pub bits: u8,
    pub codificacion: Codificacion,
    pub colorimetria: Colorimetria,
    pub hdr: Option<MetadatosHdr>,
    pub monitor: Option<Edid>,
    pub hdmi: bool,
    /// Por HDMI, el enlace FRL; `None` es TMDS.
    pub frl: Option<Frl>,
    /// La compresión de DisplayPort; la de HDMI va con su enlace.
    pub dsc_dp: Option<Compresion>,
}

impl Eleccion {
    pub fn dsc(&self) -> Option<Compresion> {
        self.dsc_dp.or_else(|| self.frl.and_then(|f| f.dsc))
    }

    /// Bits por píxel que viajan por DisplayPort, en dieciseisavos.
    pub fn bpp_16(&self) -> u32 {
        self.dsc_dp.map_or(u32::from(self.bits) * 48, |d| u32::from(d.bpp_16))
    }

    pub fn en_420(&self) -> bool {
        self.codificacion == Codificacion::Ycc420
    }

    /// Lo que corre por un cable TMDS.
    pub fn tmds_khz(&self) -> u32 {
        tmds_khz(self.modo.reloj_khz, self.bits, self.en_420())
    }

    pub fn salida(&self) -> Salida {
        // El rango de RGB por HDMI es el de los televisores, salvo que el modo
        // sea de monitor o que se pueda pedir el completo.
        let elegible = self.monitor.as_ref().is_some_and(Edid::rango_completo_elegible);
        let limitado = self.codificacion != Codificacion::Rgb || self.hdmi && !elegible && self.modo.vic > 1;
        Salida::de(self.codificacion, self.colorimetria, self.modo.alto, limitado)
    }
}

fn tmds_khz(reloj_khz: u32, bits: u8, en_420: bool) -> u32 {
    let v = u64::from(reloj_khz) * u64::from(bits.max(8)) / 8;
    (if en_420 { v / 2 } else { v }) as u32
}

/// Lo que puede el camino hasta el monitor.
pub struct Cable {
    pub dp: bool,
    pub tmds_maximo_khz: u32,
    pub hace_420: bool,
    /// Si la gráfica y el monitor tienen HDMI FRL.
    pub frl: bool,
    /// El modo que dejó puesto el firmware en ese conector.
    pub firmware: Option<Modo>,
}

/// El mismo modo, aunque el reloj difiera en lo que se pierde al leerlo.
pub fn mismo_modo(a: &Modo, b: &Modo) -> bool {
    let tiempos = |m: &Modo| (m.ancho, m.alto, m.h_total, m.h_sinc_inicio, m.h_sinc_fin, m.v_total, m.v_sinc_inicio, m.v_sinc_fin, m.entrelazado);
    tiempos(a) == tiempos(b) && a.reloj_khz.abs_diff(b.reloj_khz) <= a.reloj_khz / 200
}

/// Elige la señal que se pide, o dice por qué no se puede.
pub fn elegir(e: &Encender, monitor: Option<Edid>, c: &Cable) -> Result<Eleccion, Fallo> {
    let m = e.modo;
    let no = |que: &str| Fallo::no_soportado(&format!("{}×{} a {} kHz: {}", m.ancho, m.alto, m.reloj_khz, que));
    if m.ancho == 0 || m.alto == 0 || m.h_total <= m.ancho || m.v_total <= m.alto || m.reloj_khz == 0 {
        return Err(Fallo::nuevo(Causa::Argumento, format!("el modo {:?} no es posible", m)));
    }
    if m.h_total > 0x7fff || m.v_total > 0x7fff {
        return Err(no("los tiempos no entran en el motor"));
    }
    if m.entrelazado {
        return Err(no("los modos entrelazados"));
    }
    let igual = |lista: &[Modo]| lista.iter().any(|x| mismo_modo(x, &m));
    let del_firmware = c.firmware.is_some_and(|f| mismo_modo(&f, &m));
    let en_420 = monitor.as_ref().is_some_and(|x| igual(&x.modos_420()));
    if !del_firmware && !en_420 && !monitor.as_ref().is_some_and(|x| igual(&x.modos())) {
        return Err(no("el monitor no declara ese modo"));
    }
    let hdmi = !c.dp && monitor.as_ref().is_some_and(Edid::es_hdmi);
    let bits = match (e.bits, e.hdr) {
        (0, Some(_)) => 10,
        (0, None) => 8,
        (6, _) if c.dp => 6,
        (b @ (8 | 10), _) => b,
        (b, _) => return Err(no(&format!("{} bits por color", b))),
    };
    let profundo = monitor.as_ref().and_then(|x| x.cta.hdmi).is_some_and(|h| h.color_10_bits);
    if bits == 10 && !c.dp && !(hdmi && profundo) {
        return Err(no("el monitor no declara 10 bits por color"));
    }
    if let Some(h) = &e.hdr {
        let bit = match h.transferencia {
            Transferencia::Pq => 2,
            Transferencia::Hlg => 3,
        };
        if !monitor.as_ref().and_then(|x| x.cta.hdr).is_some_and(|x| x.curvas >> bit & 1 != 0) {
            return Err(no("el monitor no declara esa curva de HDR"));
        }
        if !c.dp && !hdmi {
            return Err(no("HDR por una DVI"));
        }
    }
    // Primero con lo que hay sin FRL, para que lo que ya cabe se ponga igual.
    let escoger = |sin_limite: bool| {
        let cabe = |en_420: bool| sin_limite || c.dp || tmds_khz(m.reloj_khz, bits, en_420) <= c.tmds_maximo_khz;
        let puede_420 = hdmi && c.hace_420 && en_420 && cabe(true);
        Ok(match e.codificacion {
            Codificacion::Automatica if cabe(false) && (!en_420 || igual(&monitor.as_ref().map(Edid::modos).unwrap_or_default())) => Codificacion::Rgb,
            Codificacion::Automatica if puede_420 => Codificacion::Ycc420,
            Codificacion::Automatica => return Err(no("no cabe en el cable")),
            Codificacion::Rgb if cabe(false) => Codificacion::Rgb,
            Codificacion::Ycc444 if hdmi && cabe(false) && monitor.as_ref().is_some_and(|x| x.cta.ycbcr_444) => Codificacion::Ycc444,
            Codificacion::Ycc420 if puede_420 => Codificacion::Ycc420,
            otra => return Err(no(&format!("la codificación {:?} por este cable", otra))),
        })
    };
    let codificacion = match escoger(false) {
        Err(_) if hdmi && c.frl => escoger(true)?,
        r => r?,
    };
    let colorimetria = e.colorimetria;
    if colorimetria != Colorimetria::Normal && !hdmi {
        return Err(no("otra colorimetría que la normal fuera de HDMI"));
    }
    Ok(Eleccion { modo: m, bits, codificacion, colorimetria, hdr: e.hdr, monitor, hdmi, frl: None, dsc_dp: None })
}

/// Una pantalla como se la quiere.
#[derive(Clone)]
pub struct Deseo {
    pub conector: u32,
    /// La misma cuenta es la misma señal: no hay que volver a encender.
    pub senal: Rc<Eleccion>,
    pub planos: [Option<Plano>; 2],
    pub cursor: Option<(Fuente, (u32, u32))>,
    pub gama: Option<Rc<Gama>>,
    pub matriz: Option<[i64; 9]>,
    pub variable: bool,
}

/// Revisa un plano contra la pantalla y su superficie.
pub fn revisar_plano(p: &Plano, m: &Modo, primario: bool) -> Result<(), Fallo> {
    let mal = |que: &str| Err(Fallo::nuevo(Causa::Argumento, format!("{}: {:?} de {:?} en {:?}", que, p.origen, p.fuente.imagen, p.destino)));
    let (o, d, i) = (&p.origen, &p.destino, &p.fuente.imagen);
    let cabe = |desde: u32, largo: u32, lado: u32| largo > 0 && desde.checked_add(largo).is_some_and(|f| f <= lado);
    if !cabe(o.x, o.ancho, i.ancho) || !cabe(o.y, o.alto, i.alto) {
        return mal("el origen se sale de la superficie");
    }
    if d.ancho == 0 || d.alto == 0 {
        return mal("el plano no tiene tamaño en la pantalla");
    }
    if crate::imagen::ventana::es_ycc(i.formato) && (o.x | o.y | o.ancho) & 1 != 0 {
        return mal("un plano YCbCr va de a pares de puntos");
    }
    let fuera = |v: i32, largo: u32, lado: u32| i64::from(v) >= i64::from(lado) || i64::from(v) + i64::from(largo) <= 0;
    if fuera(d.x, d.ancho, m.ancho) || fuera(d.y, d.alto, m.alto) {
        return mal("el plano queda fuera de la pantalla");
    }
    if primario && (d.x, d.y, d.ancho, d.alto) != (0, 0, m.ancho, m.alto) {
        return Err(Fallo::no_soportado("un plano principal que no cubra la pantalla"));
    }
    Ok(())
}
