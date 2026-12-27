//! Los demás puentes serie USB con fuente conocida: los que ya vienen
//! programados, MCT, Belkin, ARK3116, Fintek, Exar XR21, MosChip, TI
//! TUSB3410/5052 (y los Moxa UPort 11x0), Keyspan, OTi-6858, SPCP8x5,
//! uPD78F0730, KL5KUSB105, Quatech, Moxa UPort 1200 a 1600, WhiteHEAT, Digi
//! AccelePort y Edgeport.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-serie-varios.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod ark;
mod belkin;
mod digi;
mod edge;
mod exar;
mod ezusb;
mod f81534;
mod fintek;
mod keyspan;
mod klsi;
mod mct;
mod mos7715;
mod moschip;
mod mxu;
mod oti;
mod pda;
mod quatech;
mod simple;
mod spcp;
mod ti;
mod upd;
mod whiteheat;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use comun_periferico::serie::{self, Chip, Puntos};
use comun_periferico::usb::{self, Usb};
use controlador::buses::usb::{AparatoUsb, Interfaz, Punto, TipoPunto};
use controlador::familias::periferico::{ControladorPeriferico, Funcion, Periferico};
use controlador::familias::{Comun, Reanudacion};
use controlador::firmware::Firmware;
use controlador::modulo::Diario;
use controlador::{Avisos, Contexto, Fallo, Regla};

/// Todo lo que se toma por fabricante y producto.
const APARATOS: [(u16, u16); 107] = [
    // Ya programados.
    (0x0a21, 0x8001), (0x8087, 0x0716), (0x8087, 0x0801), (0x058b, 0x0041), (0x1404, 0xcddc),
    (0x03f0, 0x0121), (0x16d0, 0x0870), (0x1209, 0x8b00), (0x05c6, 0x3197), (0x0c44, 0x0022),
    (0x22b8, 0x2a64), (0x22b8, 0x2c84), (0x22b8, 0x2c64), (0x0cad, 0x9011), (0x0cad, 0x9012),
    (0x0cad, 0x9013), (0x0cad, 0x9015), (0x0cad, 0x9016), (0x0421, 0x069a), (0x09d7, 0x0100),
    (0x5345, 0x1234), (0x0908, 0x0004), (0x0fcf, 0x1008), (0x0fcf, 0x1009), (0x1d5f, 0x1004),
    (0x1cbe, 0x0103),
    // MCT, Belkin, ARK.
    (0x0711, 0x0210), (0x0711, 0x0230), (0x0711, 0x0200), (0x050d, 0x0109),
    (0x050d, 0x0103), (0x056c, 0x8007), (0x0565, 0x0001), (0x0921, 0x1000), (0x0921, 0x1200),
    (0x050d, 0x1203), (0x6547, 0x0232), (0x18ec, 0x3118),
    // Fintek.
    (0x1934, 0x0706), (0x2c42, 0x16f8), (0x2c42, 0x1602), (0x2c42, 0x1604), (0x2c42, 0x1605),
    (0x2c42, 0x1606), (0x2c42, 0x1608), (0x2c42, 0x1632), (0x2c42, 0x1634), (0x2c42, 0x1635),
    (0x2c42, 0x1636),
    // Exar.
    (0x04e2, 0x1400), (0x04e2, 0x1401), (0x04e2, 0x1402), (0x04e2, 0x1403), (0x04e2, 0x1410),
    (0x04e2, 0x1411), (0x04e2, 0x1412), (0x04e2, 0x1414), (0x04e2, 0x1420), (0x04e2, 0x1422),
    (0x04e2, 0x1424),
    // MosChip y los que lo usan.
    (0x0557, 0x2011), (0x0557, 0x7820), (0x110a, 0x2210), (0x9710, 0x7810), (0x9710, 0x7820),
    (0x9710, 0x7840), (0x9710, 0x7843), (0x0856, 0xac22), (0x0856, 0xbc00), (0x0856, 0xac24),
    (0x0856, 0xbc01), (0x0856, 0xac29), (0x0856, 0xac30), (0x0856, 0xac31), (0x0856, 0xac32),
    (0x0856, 0xac42), (0x0856, 0xbc02), (0x0856, 0xac44), (0x0856, 0xbc03), (0x9710, 0x7720),
    (0x9710, 0x7715),
    // TI 3410 y 5052.
    (0x0451, 0x3410), (0x0451, 0xf430), (0x06e0, 0xf108), (0x06e0, 0xf109), (0x06e0, 0xf110),
    (0x06e0, 0xf111), (0x06e0, 0xf112), (0x06e0, 0xf114), (0x06e0, 0xf115), (0x06e0, 0x0319),
    (0x04b3, 0x4543), (0x04b3, 0x454b), (0x04b3, 0x454c), (0x1a61, 0x3410), (0x1a61, 0x3420),
    (0x10ac, 0x0102), (0x110a, 0x1110), (0x110a, 0x1130), (0x110a, 0x1131), (0x110a, 0x1150),
    (0x110a, 0x1151), (0x14b0, 0x3410), (0x0451, 0x5053),
    // Xircom y Entrega (Keyspan PDA); los demás de Keyspan van aparte.
    (0x085a, 0x8027), (0x085a, 0x8025), (0x1645, 0x8093),
];

const TI_5052: [u16; 4] = [0x5052, 0x5152, 0x505a, 0x505f];

const KEYSPAN: [u16; 27] = [
    0x0101, 0x0102, 0x0103, 0x0104, 0x0105, 0x0106, 0x0109, 0x010b, 0x0113, 0x0114, 0x0118, 0x011a,
    0x011b, 0x0107, 0x0108, 0x010a, 0x010c, 0x010f, 0x0110, 0x0112, 0x0115, 0x0119, 0x011c, 0x0121,
    0x012a, 0x0131, 0x0135,
];

/// Fintek F81534, OTi-6858, SPCP8x5, uPD78F0730, KL5KUSB105, Quatech, WhiteHEAT, Digi y los
/// EPiC de NCR y Axiohm.
const MAS: [(u16, u16); 32] = [
    // Fintek F81532 y F81534 sin ser de la serie A.
    (0x1934, 0x1202), (0x2c42, 0x1202),
    (0x0ea0, 0x6858),
    (0x0471, 0x081e), (0x04fc, 0x0201), (0x04fc, 0x0204), (0x04fc, 0x0231), (0x04fc, 0x0235),
    (0x0409, 0x0063), (0x045b, 0x0212), (0x064b, 0x7825),
    (0x0830, 0x0080),
    (0x061d, 0xc020), (0x061d, 0xc120), (0x061d, 0xc140), (0x061d, 0xc150), (0x061d, 0xc160),
    (0x061d, 0xc170), (0x061d, 0xc1a0), (0x061d, 0xc180),
    (0x0710, 0x8001), (0x0710, 0x0001),
    (0x05c5, 0x0002), (0x05c5, 0x0004),
    (0x0404, 0x0202), (0x0404, 0x0203), (0x0404, 0x0310), (0x0404, 0x0311), (0x0404, 0x0312),
    (0x05d9, 0xa225), (0x05d9, 0xa758), (0x05d9, 0xa794),
];

const EDGEPORT: [u16; 22] = [
    0x0001, 0x0002, 0x0003, 0x0004, 0x0005, 0x0006, 0x0007, 0x0008, 0x000c, 0x000d, 0x000e, 0x000f,
    0x0010, 0x0011, 0x0012, 0x0013, 0x0014, 0x0018, 0x0019, 0x001a, 0x0801, 0x1403,
];

/// Los Moxa UPort 1200, 1400 y 1600 y las placas que hablan igual.
const MXUPORT: [u16; 24] = [
    0x1250, 0x1251, 0x1252, 0x1253, 0x1410, 0x1411, 0x1450, 0x1451, 0x1452, 0x1453, 0x1613, 0x1618,
    0x1619, 0x1653, 0x1658, 0x1659, 0x165a, 0x165b, 0x0250, 0x0450, 0x0850, 0x7002, 0x7003, 0x7004,
];

const TOTAL: usize =
    APARATOS.len() + KEYSPAN.len() + TI_5052.len() + MAS.len() + EDGEPORT.len() + MXUPORT.len() + 2;

const fn reglas() -> [Regla; TOTAL] {
    let mut r = [Regla::VACIA; TOTAL];
    let mut n = 0;
    let fijos = usb::reglas_de(&APARATOS);
    while n < APARATOS.len() {
        r[n] = fijos[n];
        n += 1;
    }
    let mut i = 0;
    while i < KEYSPAN.len() {
        r[n] = Regla::usb(0x06cd, KEYSPAN[i]);
        (n, i) = (n + 1, i + 1);
    }
    i = 0;
    while i < TI_5052.len() {
        r[n] = Regla::usb(0x0451, TI_5052[i]);
        (n, i) = (n + 1, i + 1);
    }
    let mas = usb::reglas_de(&MAS);
    i = 0;
    while i < MAS.len() {
        r[n] = mas[i];
        (n, i) = (n + 1, i + 1);
    }
    i = 0;
    while i < EDGEPORT.len() {
        r[n] = Regla::usb(edge::ION, EDGEPORT[i]);
        (n, i) = (n + 1, i + 1);
    }
    i = 0;
    while i < MXUPORT.len() {
        r[n] = Regla::usb(0x110a, MXUPORT[i]);
        (n, i) = (n + 1, i + 1);
    }
    r[n] = Regla::usb(0x110a, 0x7005);
    n += 1;
    // La interfaz serie de los aparatos de Google (ChromeOS).
    r[n] = Regla::usb_fabricante(0x18d1).interfaz_usb(0xff, 0x50, 0x01);
    r
}

controlador::modulo! {
    nombre: "ctl-periferico-serie-varios",
    familia: Periferico,
    reglas: &reglas(),
    firmware: &[
        "ti_3410.fw", "ti_5052.fw", "ti_usb-v*-p*.fw", "mts_*.fw", "moxa/moxa-*.fw",
        "keyspan/*.fw", "keyspan_pda/*.fw", "whiteheat_loader.fw", "whiteheat.fw", "edgeport/down.fw",
        "edgeport/down2.fw",
    ],
    iniciar: iniciar,
}

/// Los puntos de un tipo y sentido de la función, en orden.
fn puntos(interfaces: &[Interfaz], tipo: TipoPunto, entrada: bool) -> Vec<Punto> {
    interfaces
        .iter()
        .filter(|i| i.alternativa == 0)
        .flat_map(|i| i.puntos.iter())
        .filter(|p| p.tipo == tipo && (p.direccion & 0x80 != 0) == entrada)
        .copied()
        .collect()
}

struct Disposicion {
    entradas: Vec<Punto>,
    salidas: Vec<Punto>,
    avisos: Vec<Punto>,
}

impl Disposicion {
    fn de(interfaces: &[Interfaz]) -> Disposicion {
        Disposicion {
            entradas: puntos(interfaces, TipoPunto::Bulk, true),
            salidas: puntos(interfaces, TipoPunto::Bulk, false),
            avisos: puntos(interfaces, TipoPunto::Interrupcion, true),
        }
    }

    /// El par bulk número `i`. Con `por_paquete`, cada lectura trae uno solo.
    fn par(&self, i: usize, por_paquete: bool) -> Result<Puntos, Fallo> {
        let (Some(e), Some(s)) = (self.entradas.get(i), self.salidas.get(i)) else {
            return Err(Fallo::protocolo(format!("falta el par de puntos bulk del puerto {}", i + 1)));
        };
        let largo = if por_paquete { usize::from(e.paquete_maximo).max(8) } else { usb::largo_de_lectura(e, 4096) };
        Ok(Puntos { entrada: e.direccion, largo_entrada: largo, salida: s.direccion, estado: None })
    }

    /// El punto de interrupción número `i`, con su largo.
    fn aviso(&self, i: usize) -> Option<(u8, usize)> {
        self.avisos.get(i).map(|p| (p.direccion, usize::from(p.paquete_maximo).max(8)))
    }
}

type Puerto = (String, Box<dyn Chip>, Puntos);

fn lugar(i: usize) -> String {
    format!("{}", i + 1)
}

fn uno(chip: Box<dyn Chip>, puntos: Puntos) -> Vec<Puerto> {
    alloc::vec![(lugar(0), chip, puntos)]
}

fn nombre_simple(vendedor: u16) -> &'static str {
    match vendedor {
        0x0a21 => "Medtronic CareLink",
        0x8087 => "Intel, cargador por USB",
        0x058b => "Infineon, cargador por USB",
        0x1404 => "Funsoft",
        0x18d1 => "consola de un aparato Google",
        0x03f0 => "calculadora HP",
        0x16d0 => "Kaufmann RKS",
        0x1209 => "libtransistor",
        0x05c6 | 0x0c44 | 0x22b8 => "teléfono Motorola",
        0x0cad => "Motorola Tetra",
        0x0421 => "teléfono Nokia",
        0x09d7 => "NovAtel",
        0x5345 => "osciloscopio Owon",
        0x0908 => "Siemens MPI",
        0x0fcf => "Suunto",
        0x1d5f => "ViVOpay",
        _ => "ZIO",
    }
}

/// Los de Keyspan: sin firmware lo suben y vuelven a aparecer.
fn keyspan_puertos(
    aparato: &dyn AparatoUsb,
    d: &Disposicion,
    firmware: &Firmware,
) -> Result<Vec<Puerto>, Fallo> {
    let (vendedor, producto, version) = (aparato.fabricante(), aparato.producto(), aparato.version());
    // El 0103 es a la vez el USA-19 sin firmware y el PDA sin él: los separa
    // el bit alto de la versión.
    let pda_sin = vendedor != 0x06cd || (producto == 0x0103 && version & 0x8000 == 0);
    if producto == 0x0104 && vendedor == 0x06cd {
        let e = d.avisos.first().ok_or_else(|| Fallo::protocolo("el Keyspan PDA no trae su punto de entrada"))?;
        let s = d.salidas.first().ok_or_else(|| Fallo::protocolo("el Keyspan PDA no trae su punto de salida"))?;
        let p = Puntos {
            entrada: e.direccion,
            largo_entrada: usize::from(e.paquete_maximo).max(8),
            salida: s.direccion,
            estado: None,
        };
        return Ok(uno(Box::new(pda::Pda::default()), p));
    }
    let nombre = if pda_sin {
        Some(pda::firmware_de(vendedor))
    } else {
        keyspan::firmware_de(producto).filter(|_| version & 0x8000 != 0)
    };
    if let Some(nombre) = nombre {
        ezusb::cargar(aparato, &firmware.leer(nombre)?)?;
        return Err(Fallo::ausente("firmware subido; el aparato vuelve a aparecer"));
    }
    let modelo = keyspan::modelo_de(producto)
        .ok_or_else(|| Fallo::no_soportado("este Keyspan ya trae un firmware que no es el de sus modelos"))?;
    let compartido = Arc::new(keyspan::Compartido::default());
    Ok((0..modelo.puertos())
        .map(|i| {
            let (entrada, largo_entrada, salida, estado) = modelo.puntos(i);
            let chip: Box<dyn Chip> = Box::new(keyspan::Keyspan::nuevo(modelo, i, Arc::clone(&compartido)));
            (lugar(i), chip, Puntos { entrada, largo_entrada, salida, estado: Some((estado, 32)) })
        })
        .collect())
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, .. } = contexto;
    let mut aparato = aparato.usb()?;
    let (vendedor, producto) = (aparato.fabricante(), aparato.producto());
    let nombre = format!("serie USB {:04x}:{:04x}", vendedor, producto);

    let es_ti = matches!(
        (vendedor, producto),
        (0x0451, _) | (0x04b3, _) | (0x1a61, _) | (0x10ac, 0x0102) | (0x14b0, 0x3410) | (0x06e0, _)
    ) || (vendedor == 0x110a && matches!(producto, 0x1110 | 0x1130 | 0x1131 | 0x1150 | 0x1151));
    let es_3410 = !(vendedor == 0x0451 && TI_5052.contains(&producto));
    if es_ti {
        ti::preparar(&mut *aparato, es_3410, &firmware)?;
    }

    // El aparato de control de la serie F81534A: no tiene puertos propios.
    if (vendedor, producto) == (0x2c42, 0x16f8) {
        let usb = Arc::new(Usb::nuevo(aparato));
        fintek::encender_puertos(&usb, true)?;
        diario.anotar(String::from("puertos de la serie F81534A encendidos"));
        return Ok(Box::new(Habilitador { usb, diario }));
    }

    let interfaces = aparato.interfaces();
    let d = Disposicion::de(&interfaces);
    let numero = interfaces.first().map_or(0, |i| i.numero);
    let con_estado = |mut p: Puntos, i: usize| {
        p.estado = d.aviso(i);
        p
    };

    let puertos: Vec<Puerto> = if matches!((vendedor, producto), (0x1934 | 0x2c42, 0x1202)) {
        let usb = Usb::nuevo(aparato);
        let chips = f81534::preparar(&usb)?;
        let mut puertos: Vec<Puerto> = Vec::with_capacity(chips.len());
        for (i, chip) in chips.into_iter().enumerate() {
            puertos.push((lugar(i), chip, d.par(0, false)?));
        }
        return serie::armar(Arc::new(usb), avisos, diario, nombre, puertos);
    } else if vendedor == 0x0ea0 {
        let mut p = d.par(0, false)?;
        p.estado = d.aviso(0);
        uno(Box::new(oti::Oti::default()), p)
    } else if matches!(vendedor, 0x0471 | 0x04fc) {
        uno(Box::new(spcp::Spcp { sin_modem: producto == 0x0201 }), d.par(0, false)?)
    } else if matches!(vendedor, 0x0409 | 0x045b | 0x064b) {
        uno(Box::new(upd::Upd::default()), d.par(0, false)?)
    } else if vendedor == 0x0830 {
        uno(Box::new(klsi::Klsi::default()), d.par(0, true)?)
    } else if (vendedor, producto) == (0x061d, 0xc020) {
        let usb = Usb::nuevo(aparato);
        quatech::preparar_ssu(&usb)?;
        let p = uno(Box::new(quatech::Quatech::ssu()), d.par(0, true)?);
        return serie::armar(Arc::new(usb), avisos, diario, nombre, p);
    } else if vendedor == 0x061d {
        let n = match producto {
            0xc120 => 1,
            0xc140 | 0xc150 => 2,
            0xc160 | 0xc170 => 4,
            _ => 8,
        };
        let usb = Usb::nuevo(aparato);
        quatech::encender(&usb)?;
        let comun = Arc::new(quatech::Compartido::default());
        let mut puertos: Vec<Puerto> = Vec::with_capacity(n);
        for i in 0..n {
            let chip: Box<dyn Chip> = Box::new(quatech::Quatech::de_segunda(i, Arc::clone(&comun)));
            puertos.push((lugar(i), chip, d.par(0, false)?));
        }
        return serie::armar(Arc::new(usb), avisos, diario, nombre, puertos);
    } else if vendedor == 0x0710 {
        return whiteheat_armar(aparato, &d, avisos, &firmware, diario, nombre);
    } else if vendedor == 0x05c5 {
        digi_puertos(&d, producto)?
    } else if vendedor == edge::ION || matches!(vendedor, 0x0404 | 0x05d9) {
        let usb = Usb::nuevo(aparato);
        let (n, puede) = if vendedor == edge::ION {
            edge::preparar(&usb, producto, &firmware, &mut diario)?;
            (edge::puertos_de(producto).ok_or_else(|| Fallo::no_soportado("este Edgeport"))?, None)
        } else {
            let (n, puede) = edge::epic(&usb)?;
            (n.clamp(1, 8), Some(puede))
        };
        let p = d.par(0, false)?;
        let comun = Arc::new(edge::Compartido::nuevo(p.entrada, p.salida, puede));
        let mut puertos: Vec<Puerto> = Vec::with_capacity(n);
        for i in 0..n {
            let mut p = d.par(0, false)?;
            p.estado = d.aviso(0);
            let chip: Box<dyn Chip> = Box::new(edge::Edge::nuevo(i, Arc::clone(&comun)));
            puertos.push((lugar(i), chip, p));
        }
        return serie::armar(Arc::new(usb), avisos, diario, nombre, puertos);
    } else if let Some((n, familia)) = mxu::modelo(producto).filter(|_| vendedor == 0x110a) {
        let usb = Usb::nuevo(aparato);
        mxu::preparar(&usb, producto, familia, &firmware, &mut diario)?;
        // El primer punto de entrada trae los datos y el segundo, los avisos.
        let avisos_de = d.entradas.get(1).ok_or_else(|| Fallo::protocolo("el Moxa no trae su punto de avisos"))?;
        let estado = Some((avisos_de.direccion, usb::largo_de_lectura(avisos_de, 512)));
        let comun = Arc::new(mxu::Compartido::default());
        let mut puertos: Vec<Puerto> = Vec::with_capacity(n);
        for i in 0..n {
            mxu::preparar_puerto(&usb, i)?;
            let mut p = d.par(0, false)?;
            p.estado = estado;
            let chip: Box<dyn Chip> = Box::new(mxu::Mxu::nuevo(i, Arc::clone(&comun)));
            puertos.push((lugar(i), chip, p));
        }
        return serie::armar(Arc::new(usb), avisos, diario, nombre, puertos);
    } else if vendedor == 0x06cd || matches!((vendedor, producto), (0x085a, _) | (0x1645, 0x8093)) {
        keyspan_puertos(&*aparato, &d, &firmware)?
    } else if es_ti {
        let n = if es_3410 { 1 } else { 2 };
        let mut puertos = Vec::with_capacity(n);
        for i in 0..n {
            let mut p = d.par(i, false)?;
            // Los avisos son uno para todo el aparato: solo sirven con un puerto.
            if n == 1 {
                p.estado = d.aviso(0);
            }
            let chip: Box<dyn Chip> = Box::new(ti::Ti::nuevo(es_3410, i, vendedor, producto));
            puertos.push((lugar(i), chip, p));
        }
        puertos
    } else if vendedor == 0x0711 || (vendedor, producto) == (0x050d, 0x0109) {
        // MCT: los datos llegan por el primer punto de interrupción.
        let (entrada, largo_entrada) = d.aviso(0).ok_or_else(|| Fallo::protocolo("el MCT no trae su punto de entrada"))?;
        let s = d.salidas.first().ok_or_else(|| Fallo::protocolo("el MCT no trae su punto de salida"))?;
        let p = Puntos { entrada, largo_entrada, salida: s.direccion, estado: d.aviso(1) };
        uno(Box::new(mct::Mct::nuevo(producto)), p)
    } else if matches!((vendedor, producto), (0x050d, _) | (0x056c, 0x8007) | (0x0565, 0x0001) | (0x0921, _)) {
        uno(Box::new(belkin::Belkin), con_estado(d.par(0, false)?, 0))
    } else if matches!(vendedor, 0x6547 | 0x18ec) {
        uno(Box::new(ark::Ark::nuevo(vendedor)), con_estado(d.par(0, false)?, 0))
    } else if matches!(vendedor, 0x1934 | 0x2c42) {
        uno(Box::new(fintek::Fintek::nuevo(vendedor == 0x2c42)), d.par(0, true)?)
    } else if vendedor == 0x04e2 {
        let tipo = exar::Exar::tipo_de(producto).ok_or_else(|| Fallo::no_soportado("este Exar"))?;
        uno(Box::new(exar::Exar::nuevo(tipo, numero)), d.par(0, false)?)
    } else if (vendedor, producto) == (0x9710, 0x7715) {
        // Su primer par es el del puerto paralelo.
        let salida = d.par(0, false)?.salida;
        let p = uno(Box::new(moschip::Mos7720::nuevo(0)), d.par(1, false)?);
        let usb = Arc::new(Usb::nuevo(aparato));
        let serie = serie::armar(Arc::clone(&usb), avisos, diario, nombre, p)?;
        return Ok(Box::new(mos7715::ConParalelo::nuevo(serie, usb, salida)?));
    } else if (vendedor, producto) == (0x9710, 0x7720) {
        let mut puertos = Vec::with_capacity(2);
        for i in 0..2 {
            let chip: Box<dyn Chip> = Box::new(moschip::Mos7720::nuevo(i));
            puertos.push((lugar(i), chip, d.par(i, false)?));
        }
        puertos
    } else if matches!(vendedor, 0x9710 | 0x0557 | 0x110a | 0x0856) {
        let luz = (vendedor, producto) == (0x9710, 0x7810);
        let n = match (vendedor, producto) {
            (0x9710, 0x7840) | (0x0557, 0x2011) => 4,
            (0x9710, 0x7843) => 3,
            (0x9710, 0x7820) | (0x0557, 0x7820) | (0x110a, 0x2210) => 2,
            (0x9710, 0x7810) => 1,
            // Los de B&B no lo dicen en la tabla: se le pregunta al chip.
            _ => {
                let usb = Usb::nuevo(aparato);
                let n = moschip::contar(&usb)?;
                return serie::armar(Arc::new(usb), avisos, diario, nombre, mos7840(&d, n, false)?);
            }
        };
        mos7840(&d, n, luz)?
    } else {
        // Los que ya vienen programados; alguno con más de un puerto.
        let n = if vendedor == 0x09d7 { d.entradas.len().min(d.salidas.len()).min(3) } else { 1 };
        let mut puertos = Vec::with_capacity(n);
        for i in 0..n.max(1) {
            let chip: Box<dyn Chip> = Box::new(simple::Simple(nombre_simple(vendedor)));
            puertos.push((lugar(i), chip, d.par(i, false)?));
        }
        puertos
    };

    serie::armar(Arc::new(Usb::nuevo(aparato)), avisos, diario, nombre, puertos)
}

/// El WhiteHEAT sin firmware lo sube y vuelve a aparecer; con él, tiene cuatro
/// puertos y un quinto par para las órdenes.
fn whiteheat_armar(
    aparato: Box<dyn AparatoUsb>,
    d: &Disposicion,
    avisos: Avisos,
    firmware: &Firmware,
    mut diario: Diario,
    nombre: String,
) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    if aparato.producto() == 0x0001 {
        for archivo in ["whiteheat_loader.fw", "whiteheat.fw"] {
            ezusb::cargar(&*aparato, &firmware.leer(archivo)?)?;
        }
        return Err(Fallo::ausente("firmware subido; el aparato vuelve a aparecer"));
    }
    let (Some(e), Some(s)) = (d.entradas.get(4), d.salidas.get(4)) else {
        return Err(Fallo::protocolo("el WhiteHEAT no trae su par de órdenes"));
    };
    let mandos = Arc::new(whiteheat::Mandos::nuevo(e.direccion, s.direccion));
    let usb = Usb::nuevo(aparato);
    let version = mandos.comprobar(&usb)?;
    diario.anotar(format!("firmware del WhiteHEAT, versión {}", version));
    let mut puertos: Vec<Puerto> = Vec::with_capacity(4);
    for i in 0..4 {
        let chip: Box<dyn Chip> = Box::new(whiteheat::Whiteheat::nuevo(i, Arc::clone(&mandos)));
        puertos.push((lugar(i), chip, d.par(i, false)?));
    }
    serie::armar(Arc::new(usb), avisos, diario, nombre, puertos)
}

/// El USB-2 trae dos puertos serie y uno paralelo; el USB-4, cuatro serie. El
/// par que sigue a los puertos es el de las órdenes y los avisos.
fn digi_puertos(d: &Disposicion, producto: u16) -> Result<Vec<Puerto>, Fallo> {
    let n: usize = if producto == 0x0002 { 3 } else { 4 };
    let (Some(avisos), Some(ordenes)) = (d.entradas.get(n), d.salidas.get(n)) else {
        return Err(Fallo::protocolo("el Digi no trae su par de órdenes"));
    };
    let estado = Some((avisos.direccion, usize::from(avisos.paquete_maximo).max(8)));
    let comun = Arc::new(digi::Compartido::nuevo(ordenes.direccion));
    let mut puertos = Vec::with_capacity(n);
    for i in 0..n {
        let mut p = d.par(i, true)?;
        p.estado = estado;
        let paralelo = producto == 0x0002 && i == 2;
        let chip: Box<dyn Chip> = Box::new(digi::Digi::nuevo(i, p.salida, paralelo, Arc::clone(&comun)));
        puertos.push((lugar(i), chip, p));
    }
    Ok(puertos)
}

/// Con `luz`, el aparato tiene un indicador que se enciende con el puerto.
fn mos7840(d: &Disposicion, n: usize, luz: bool) -> Result<Vec<Puerto>, Fallo> {
    let mut puertos = Vec::with_capacity(n);
    for i in 0..n {
        let mut p = d.par(i, false)?;
        // Con dos puertos, el segundo usa los puntos del tercero físico.
        if n == 2 && i == 1 {
            p.entrada = p.entrada.saturating_add(2);
            p.salida = p.salida.saturating_add(2);
        }
        let chip: Box<dyn Chip> = Box::new(moschip::Mos7840::nuevo(i, n).con_luz(luz));
        puertos.push((lugar(i), chip, p));
    }
    Ok(puertos)
}

/// El aparato de control de los F81534A: mientras esté tomado, los puertos están
/// encendidos.
struct Habilitador {
    usb: Arc<Usb>,
    diario: Diario,
}

impl Comun for Habilitador {
    fn describir(&self) -> String {
        String::from("Fintek F81534A: control que enciende los puertos serie")
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.usb.aparato().ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        fintek::encender_puertos(&self.usb, true)?;
        Ok(Reanudacion::default())
    }
}

impl ControladorPeriferico for Habilitador {
    fn funciones(&mut self) -> Vec<(String, Funcion)> {
        Vec::new()
    }
}

impl Drop for Habilitador {
    fn drop(&mut self) {
        let _ = fintek::encender_puertos(&self.usb, false);
    }
}
