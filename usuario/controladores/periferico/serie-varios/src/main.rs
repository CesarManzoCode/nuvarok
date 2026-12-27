//! Los demás puentes serie USB con fuente conocida: los que ya vienen
//! programados, MCT, Belkin, ARK3116, Fintek, Exar XR21, MosChip, TI
//! TUSB3410/5052 (y los Moxa UPort 11x0) y Keyspan.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-serie-varios.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod ark;
mod belkin;
mod exar;
mod ezusb;
mod fintek;
mod keyspan;
mod mct;
mod moschip;
mod pda;
mod simple;
mod ti;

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
use controlador::{Contexto, Fallo, Regla};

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

const TOTAL: usize = APARATOS.len() + KEYSPAN.len() + TI_5052.len() + 1;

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
        "keyspan/*.fw", "keyspan_pda/*.fw",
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
    ) || (vendedor == 0x110a && producto != 0x2210);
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

    let puertos: Vec<Puerto> = if vendedor == 0x06cd || matches!((vendedor, producto), (0x085a, _) | (0x1645, 0x8093)) {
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
        uno(Box::new(moschip::Mos7720::nuevo(0)), d.par(1, false)?)
    } else if (vendedor, producto) == (0x9710, 0x7720) {
        let mut puertos = Vec::with_capacity(2);
        for i in 0..2 {
            let chip: Box<dyn Chip> = Box::new(moschip::Mos7720::nuevo(i));
            puertos.push((lugar(i), chip, d.par(i, false)?));
        }
        puertos
    } else if matches!(vendedor, 0x9710 | 0x0557 | 0x110a | 0x0856) {
        let n = match (vendedor, producto) {
            (0x9710, 0x7840) | (0x0557, 0x2011) => 4,
            (0x9710, 0x7843) => 3,
            (0x9710, 0x7820) | (0x0557, 0x7820) | (0x110a, 0x2210) => 2,
            (0x9710, 0x7810) => 1,
            // Los de B&B no lo dicen en la tabla: se le pregunta al chip.
            _ => {
                let usb = Usb::nuevo(aparato);
                let n = moschip::contar(&usb)?;
                return serie::armar(Arc::new(usb), avisos, diario, nombre, mos7840(&d, n)?);
            }
        };
        mos7840(&d, n)?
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

fn mos7840(d: &Disposicion, n: usize) -> Result<Vec<Puerto>, Fallo> {
    let mut puertos = Vec::with_capacity(n);
    for i in 0..n {
        let mut p = d.par(i, false)?;
        // Con dos puertos, el segundo usa los puntos del tercero físico.
        if n == 2 && i == 1 {
            p.entrada = p.entrada.saturating_add(2);
            p.salida = p.salida.saturating_add(2);
        }
        let chip: Box<dyn Chip> = Box::new(moschip::Mos7840::nuevo(i, n));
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
