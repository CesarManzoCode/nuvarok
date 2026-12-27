//! El Sony RC-S380 (Port-100): el chip solo manda y recibe por radio, así que
//! la anticolisión, la activación e ISO-DEP se hacen aquí.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::periferico::{Etiqueta, InfoNfc, LectorNfc, TipoEtiqueta};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use nfc::emulacion::Tipo4;
use nfc::isodep;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

use crate::Lector;
use crate::pn533::Puntos;

const HACIA: u8 = 0xd6;
const DEL: u8 = 0xd7;
const PONER_RF: u8 = 0x00;
const PONER_PROTOCOLO: u8 = 0x02;
const COMUNICAR: u8 = 0x04;
const CAMPO: u8 = 0x06;
const VERSION: u8 = 0x20;
const TIPOS_DE_ORDEN: u8 = 0x28;
const PONER_TIPO: u8 = 0x2a;
const DESTINO_RF: u8 = 0x40;
const DESTINO_PROTOCOLO: u8 = 0x42;
const DESTINO_COMUNICAR: u8 = 0x48;
const ACK: [u8; 6] = [0x00, 0x00, 0xff, 0x00, 0xff, 0x00];
const PLAZO_MS: u64 = 1_000;

// Estados de la radio.
const SIN_RESPUESTA: u32 = 0x0000_0080;
const SIN_CAMPO: u32 = 0x0000_0400;

// Parámetros del protocolo del iniciador, por número.
const GUARDA: u8 = 0x00;
const CRC_PONER: u8 = 0x01;
const CRC_MIRAR: u8 = 0x02;
const PARIDAD_PONER: u8 = 0x04;
const BITS_ULTIMO: u8 = 0x07;
const SOF_PONER: u8 = 0x09;
const SOF_MIRAR: u8 = 0x0a;
const EOF_PONER: u8 = 0x0b;
const EOF_MIRAR: u8 = 0x0c;
const TRAMA_TIPO1: u8 = 0x11;

/// Los valores de partida de todos los parámetros.
const DE_PARTIDA: [u8; 38] = [
    0x00, 0x18, 0x01, 0x01, 0x02, 0x01, 0x03, 0x00, 0x04, 0x00, 0x05, 0x00, 0x06, 0x00, 0x07, 0x08, 0x08, 0x00, 0x09, 0x00,
    0x0a, 0x00, 0x0b, 0x00, 0x0c, 0x00, 0x0e, 0x04, 0x0f, 0x00, 0x10, 0x00, 0x11, 0x00, 0x12, 0x00, 0x13, 0x06,
];

#[derive(Default)]
struct Estado {
    activa: Option<TipoEtiqueta>,
    bloques: Option<isodep::Lector>,
}

pub struct Port100 {
    puntos: Puntos,
    version: String,
    estado: Mutex<Estado>,
}

fn crc_a(d: &[u8]) -> [u8; 2] {
    let mut v = 0x6363u16;
    for &b in d {
        v ^= u16::from(b);
        for _ in 0..8 {
            v = if v & 1 != 0 { v >> 1 ^ 0x8408 } else { v >> 1 };
        }
    }
    v.to_le_bytes()
}

impl Port100 {
    pub fn nuevo(puntos: Puntos, diario: &mut Diario) -> Result<Port100, Fallo> {
        let mut p = Port100 { puntos, version: String::new(), estado: Mutex::new(Estado::default()) };
        // Un ACK abandona lo que hubiera quedado de antes.
        p.puntos.escribir(&ACK, true)?;
        let mut basura = Vec::new();
        for _ in 0..4 {
            if p.puntos.leer(&mut basura, Instante::ahora() + Duracion::desde_ms(20)).is_err() {
                break;
            }
        }
        p.preparar()?;
        let v = p.orden(VERSION, &[], PLAZO_MS)?;
        p.version = match v[..] {
            [a, b, ..] => format!("Port-100 v{:x}.{:02x}", b, a),
            _ => String::from("Port-100"),
        };
        diario.anotar(format!("RC-S380: {}", p.version));
        Ok(p)
    }

    fn preparar(&self) -> Result<(), Fallo> {
        let m = self.orden(TIPOS_DE_ORDEN, &[], PLAZO_MS)?;
        let mascara = m.get(..8).map_or(0, |b| u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]));
        if mascara == 0 {
            return Err(Fallo::protocolo("el RC-S380 no dice qué órdenes admite"));
        }
        self.exigir(PONER_TIPO, &[u8::from(mascara & 2 != 0)])?;
        self.exigir(CAMPO, &[0])
    }

    /// Una orden del chip y su respuesta, sin `D7 orden+1`.
    fn orden(&self, codigo: u8, datos: &[u8], plazo_ms: u64) -> Result<Vec<u8>, Fallo> {
        let largo = u16::try_from(datos.len() + 2).map_err(|_| Fallo::no_soportado("una trama tan larga en el RC-S380"))?;
        let [a, b] = largo.to_le_bytes();
        let mut t = alloc::vec![0x00, 0x00, 0xff, 0xff, 0xff, a, b, a.wrapping_add(b).wrapping_neg(), HACIA, codigo];
        t.extend_from_slice(datos);
        let suma = t[8..].iter().fold(0u8, |s, &x| s.wrapping_add(x));
        t.extend_from_slice(&[suma.wrapping_neg(), 0x00]);
        self.puntos.escribir(&t, true)?;
        let limite = Instante::ahora() + Duracion::desde_ms(plazo_ms + PLAZO_MS);
        let mut r = Vec::new();
        let mut con_ack = false;
        loop {
            if !con_ack && r.len() >= ACK.len() {
                if r[..ACK.len()] != ACK {
                    return Err(Fallo::protocolo("el RC-S380 no confirmó la orden"));
                }
                r.drain(..ACK.len());
                con_ack = true;
                continue;
            }
            if con_ack && r.len() >= 8 {
                let n = usize::from(u16::from_le_bytes([r[5], r[6]]));
                if r[..5] != [0x00, 0x00, 0xff, 0xff, 0xff] || n < 2 {
                    return Err(Fallo::protocolo("el RC-S380 mandó una trama rota"));
                }
                if let Some(cuerpo) = r.get(8..8 + n) {
                    if cuerpo[0] != DEL || cuerpo[1] != codigo + 1 {
                        return Err(Fallo::protocolo(format!("el RC-S380 contestó otra cosa a la orden {:#04x}", codigo)));
                    }
                    return Ok(cuerpo[2..].to_vec());
                }
            }
            if let Err(f) = self.puntos.leer(&mut r, limite) {
                let _ = self.puntos.escribir(&ACK, true);
                return Err(f);
            }
        }
    }

    /// Una orden cuya respuesta es solo un estado.
    fn exigir(&self, codigo: u8, datos: &[u8]) -> Result<(), Fallo> {
        match self.orden(codigo, datos, PLAZO_MS)?.first() {
            Some(0) | None => Ok(()),
            Some(&e) => Err(Fallo::nuevo(Causa::Rechazado, format!("el RC-S380 rechazó la orden {:#04x}: estado {}", codigo, e))),
        }
    }

    fn radio(&self, rf: [u8; 4], parametros: &[u8]) -> Result<(), Fallo> {
        self.exigir(PONER_RF, &rf)?;
        self.exigir(PONER_PROTOCOLO, &DE_PARTIDA)?;
        self.exigir(PONER_PROTOCOLO, parametros)
    }

    fn parametros(&self, p: &[u8]) -> Result<(), Fallo> {
        self.exigir(PONER_PROTOCOLO, p)
    }

    /// Manda una trama por radio y trae la respuesta.
    fn comunicar(&self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        // El plazo va en décimas de milisegundo.
        let t = (plazo_ms.saturating_add(1)).saturating_mul(10).min(0xffff) as u16;
        let mut o = t.to_le_bytes().to_vec();
        o.extend_from_slice(datos);
        let r = self.orden(COMUNICAR, &o, u64::from(plazo_ms))?;
        let [a, b, c, d, ..] = r[..] else { return Err(Fallo::protocolo("el RC-S380 contestó sin estado")) };
        match u32::from_le_bytes([a, b, c, d]) {
            // Tras el estado va un byte de bits recibidos.
            0 => Ok(r.get(5..).unwrap_or_default().to_vec()),
            e if e & SIN_RESPUESTA != 0 => Err(Fallo::plazo("que la etiqueta conteste")),
            e => Err(Fallo::protocolo(format!("error de radio {:#010x}", e))),
        }
    }

    /// `None` si nada contestó; los errores de radio también cuentan como nada.
    fn probar(&self, datos: &[u8]) -> Result<Option<Vec<u8>>, Fallo> {
        match self.comunicar(datos, 30) {
            Ok(r) => Ok(Some(r)),
            Err(f) if f.causa == Causa::PlazoVencido || f.causa == Causa::Protocolo => Ok(None),
            Err(f) => Err(f),
        }
    }

    fn tipo_a(&self) -> Result<Option<(Etiqueta, Option<isodep::Lector>)>, Fallo> {
        self.radio([2, 3, 15, 3], &[GUARDA, 6, CRC_PONER, 0, CRC_MIRAR, 0, 0x05, 1, BITS_ULTIMO, 7])?;
        // SENS_REQ.
        let Some(atqa) = self.probar(&[0x26])? else { return Ok(None) };
        let [a, b] = atqa[..] else { return Ok(None) };
        let mut e = Etiqueta { atq: alloc::vec![a, b], ..Etiqueta::default() };
        if a & 0x1f == 0 {
            // Tipo 1: se identifica con RID.
            self.parametros(&[BITS_ULTIMO, 8, CRC_PONER, 2, CRC_MIRAR, 2, TRAMA_TIPO1, 2])?;
            if b & 0x0f != 0x0c {
                return Ok(None);
            }
            let Some(rid) = self.probar(&[0x78, 0, 0, 0, 0, 0, 0])? else { return Ok(None) };
            let Some(uid) = rid.get(2..6) else { return Ok(None) };
            e.tipo = TipoEtiqueta::Tipo1;
            e.uid = uid.to_vec();
            return Ok(Some((e, None)));
        }
        self.parametros(&[BITS_ULTIMO, 8, PARIDAD_PONER, 1])?;
        let mut sak = None;
        for cascada in [0x93, 0x95, 0x97] {
            self.parametros(&[CRC_PONER, 0, CRC_MIRAR, 0])?;
            let Some(sdd) = self.probar(&[cascada, 0x20])? else { return Ok(None) };
            let Some(sdd) = sdd.get(..5) else { return Ok(None) };
            self.parametros(&[CRC_PONER, 1, CRC_MIRAR, 1])?;
            let mut elegir = alloc::vec![cascada, 0x70];
            elegir.extend_from_slice(sdd);
            let Some(r) = self.probar(&elegir)? else { return Ok(None) };
            let Some(&s) = r.first() else { return Ok(None) };
            if s & 0x04 != 0 {
                // El primero es la marca de cascada.
                e.uid.extend_from_slice(&sdd[1..4]);
            } else {
                e.uid.extend_from_slice(&sdd[..4]);
                sak = Some(s);
                break;
            }
        }
        let Some(sak) = sak else { return Ok(None) };
        e.sak = alloc::vec![sak];
        if sak == 0 {
            e.tipo = TipoEtiqueta::Tipo2;
            // ACK y NAK son de 4 bits y sin CRC: se mira aquí.
            self.parametros(&[CRC_MIRAR, 0])?;
            return Ok(Some((e, None)));
        }
        if sak & 0x20 == 0 {
            e.tipo = TipoEtiqueta::Otra;
            return Ok(Some((e, None)));
        }
        // RATS: tramas de hasta 256.
        let Some(ats) = self.probar(&[isodep::RATS, 0x80])? else { return Ok(None) };
        let bloques = isodep::Lector::de_ats(&ats);
        e.tipo = TipoEtiqueta::Tipo4A;
        e.ats = ats;
        Ok(Some((e, Some(bloques))))
    }

    fn tipo_b(&self) -> Result<Option<(Etiqueta, Option<isodep::Lector>)>, Fallo> {
        let p = [GUARDA, 20, CRC_PONER, 1, CRC_MIRAR, 1, SOF_PONER, 1, SOF_MIRAR, 1, EOF_PONER, 1, EOF_MIRAR, 1];
        self.radio([3, 7, 15, 7], &p)?;
        // SENSB_REQ para cualquier familia.
        let Some(atqb) = self.probar(&[0x05, 0x00, 0x10])? else { return Ok(None) };
        let Some(atqb) = atqb.get(..12).filter(|a| a[0] == 0x50) else { return Ok(None) };
        let mut e = Etiqueta { uid: atqb[1..5].to_vec(), atq: atqb.to_vec(), ..Etiqueta::default() };
        if atqb[10] & 1 == 0 {
            e.tipo = TipoEtiqueta::Otra;
            return Ok(Some((e, None)));
        }
        // ATTRIB: tramas de 256, sin DID.
        let mut attrib = alloc::vec![0x1d];
        attrib.extend_from_slice(&e.uid);
        attrib.extend_from_slice(&[0x00, 0x08, atqb[10] & 0x07, 0x00]);
        let Some(r) = self.probar(&attrib)? else { return Ok(None) };
        e.tipo = TipoEtiqueta::Tipo4B;
        e.ats = r;
        Ok(Some((e, Some(isodep::Lector::de_atqb(atqb)))))
    }

    fn tipo_f(&self, rf: [u8; 4]) -> Result<Option<(Etiqueta, Option<isodep::Lector>)>, Fallo> {
        self.radio(rf, &[GUARDA, 24])?;
        // SENSF_REQ para cualquier sistema, pidiendo su código.
        let Some(r) = self.probar(&[0x06, 0x00, 0xff, 0xff, 0x01, 0x00])? else { return Ok(None) };
        if r.len() < 18 || r[1] != 0x01 {
            return Ok(None);
        }
        let e = Etiqueta {
            tipo: TipoEtiqueta::Tipo3,
            uid: r[2..10].to_vec(),
            sak: r.get(18..20).unwrap_or_default().to_vec(),
            ..Etiqueta::default()
        };
        Ok(Some((e, None)))
    }

    fn pasada(&self) -> Result<Option<(Etiqueta, Option<isodep::Lector>)>, Fallo> {
        if let Some(h) = self.tipo_a()? {
            return Ok(Some(h));
        }
        if let Some(h) = self.tipo_b()? {
            return Ok(Some(h));
        }
        if let Some(h) = self.tipo_f([1, 1, 15, 1])? {
            return Ok(Some(h));
        }
        self.tipo_f([1, 2, 15, 2])
    }

    fn apagar(&self) -> Result<(), Fallo> {
        *self.estado.tomar() = Estado::default();
        self.exigir(CAMPO, &[0])
    }

    fn emular_en(&self, tipo4: &mut Tipo4, limite: Instante) -> Result<(), Fallo> {
        // 106 kbit/s como destino.
        self.exigir(DESTINO_RF, &[8, 11])?;
        self.exigir(DESTINO_PROTOCOLO, &[0x00, 0x01, 0x01, 0x01, 0x02, 0x07])?;
        // Sin error por quedarse sin campo.
        self.exigir(DESTINO_PROTOCOLO, &[0x01, 0x00])?;
        // SENS_RES, tres bytes de NFCID1 (el chip antepone 0x08) y SEL_RES.
        let t = (nv::tiempo::monotonico() as u64).to_le_bytes();
        let nfca = [0x04, 0x00, t[0], t[1], t[2], 0x20];
        let mut tarjeta = isodep::Tarjeta::default();
        let mut mandar: Vec<u8> = Vec::new();
        while !limite.vencido() {
            let falta = limite.duracion_desde(Instante::ahora()).como_ms().clamp(1, 1_000) as u16;
            // Guarda, plazo de envío, activación automática y sus datos.
            let mut o = alloc::vec![0, 0, 0xff, 0xff, 1];
            o.extend_from_slice(&nfca);
            o.extend_from_slice(&[0; 18]);
            o.extend_from_slice(&[0, 0]);
            o.extend_from_slice(&falta.to_le_bytes());
            o.append(&mut mandar);
            let r = self.orden(DESTINO_COMUNICAR, &o, u64::from(falta))?;
            // Modo, estado de la respuesta, activado y estado de la radio.
            let estado = r.get(3..7).map_or(SIN_RESPUESTA, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            if estado & SIN_CAMPO != 0 && tipo4.leido() {
                return Ok(());
            }
            if estado != 0 {
                continue;
            }
            let trama = r.get(7..).unwrap_or_default();
            if let Some(c) = tarjeta.atender(trama, &mut |apdu| tipo4.responder(apdu)) {
                mandar = c;
            }
            if tarjeta.soltada() && tipo4.leido() {
                // La confirmación del DESELECT todavía sale.
                let mut o = alloc::vec![0, 0, 0xff, 0xff, 0];
                o.extend_from_slice(&[0; 26]);
                o.extend_from_slice(&[0, 0]);
                o.append(&mut mandar);
                let _ = self.orden(DESTINO_COMUNICAR, &o, PLAZO_MS);
                return Ok(());
            }
        }
        Ok(())
    }
}

impl LectorNfc for Port100 {
    fn info(&self) -> InfoNfc {
        InfoNfc {
            chip: self.version.clone(),
            tipos: alloc::vec![
                TipoEtiqueta::Tipo1,
                TipoEtiqueta::Tipo2,
                TipoEtiqueta::Tipo3,
                TipoEtiqueta::Tipo4A,
                TipoEtiqueta::Tipo4B
            ],
            emula: true,
        }
    }

    fn buscar(&self, plazo_ms: u32) -> Result<Option<Etiqueta>, Fallo> {
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        let mut estado = self.estado.tomar();
        *estado = Estado::default();
        self.exigir(CAMPO, &[1])?;
        loop {
            if let Some((e, bloques)) = self.pasada()? {
                *estado = Estado { activa: Some(e.tipo), bloques };
                return Ok(Some(e));
            }
            if limite.vencido() {
                self.exigir(CAMPO, &[0])?;
                return Ok(None);
            }
            controlador::espera::pausa_ms(50);
        }
    }

    fn intercambiar(&self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let mut estado = self.estado.tomar();
        let Some(tipo) = estado.activa else {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay una etiqueta activada"));
        };
        let plazo_ms = plazo_ms.clamp(30, 5_000);
        if let Some(bloques) = estado.bloques.as_mut() {
            let mut canal = |t: &[u8], ms: u32| self.comunicar(t, ms);
            return bloques.intercambiar(datos, &mut canal);
        }
        let mut r = self.comunicar(datos, plazo_ms)?;
        if tipo == TipoEtiqueta::Tipo2 {
            match r.len() {
                // ACK (0x0A) o NAK.
                1 if r[0] & 0x0f == 0x0a => r.clear(),
                1 => return Err(Fallo::nuevo(Causa::Rechazado, format!("la etiqueta contestó NAK {:#x}", r[0] & 0x0f))),
                n if n > 2 => {
                    let (d, c) = r.split_at(n - 2);
                    if c != crc_a(d) {
                        return Err(Fallo::protocolo("la respuesta de la etiqueta llegó mal"));
                    }
                    r.truncate(n - 2);
                }
                _ => {}
            }
        }
        Ok(r)
    }

    fn soltar(&self) -> Result<(), Fallo> {
        {
            let mut estado = self.estado.tomar();
            if estado.bloques.take().is_some() {
                // S(DESELECT), sin esperar más de la cuenta.
                let _ = self.comunicar(&[isodep::S_SOLTAR], 30);
            }
        }
        self.apagar()
    }

    fn emular(&self, ndef: &[u8], plazo_ms: u32) -> Result<bool, Fallo> {
        let mut tipo4 = Tipo4::nueva(ndef).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el mensaje no cabe en una etiqueta de tipo 4"))?;
        self.soltar()?;
        let _turno = self.estado.tomar();
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        let r = self.emular_en(&mut tipo4, limite);
        let apagado = self.exigir(CAMPO, &[0]);
        r?;
        apagado?;
        Ok(tipo4.leido())
    }
}

impl Lector for Port100 {
    fn suspender(&self) -> Vec<String> {
        let _ = self.apagar();
        self.puntos.suspender()
    }

    fn reanudar(&self) -> Result<(), Fallo> {
        self.puntos.reanudar()?;
        self.preparar()
    }

    fn retirar(&self) {
        self.puntos.retirar();
    }

    fn ausente(&self) -> bool {
        self.puntos.ausente()
    }
}
