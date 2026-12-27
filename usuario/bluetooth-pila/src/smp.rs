//! El gestor de seguridad de LE (volumen 3, parte H): emparejamiento heredado y
//! Secure Connections, reparto de claves y derivación de claves entre LE y
//! BR/EDR.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use cripto::bluetooth as cr;

use crate::datos::{Direccion, TipoDireccion, juntar, u16_en};
use crate::hci::{Hci, orden};
use crate::l2cap::{L2cap, Nivel, cid};
use crate::seguridad::{Azar, Capacidad, EventoSeg, Pregunta, Respuesta};
use crate::vinculos::{ClaveEnlace, Ltk, Vinculo, Vinculos};

mod pdu {
    pub const PEDIDO: u8 = 0x01;
    pub const RESPUESTA: u8 = 0x02;
    pub const CONFIRMACION: u8 = 0x03;
    pub const ALEATORIO: u8 = 0x04;
    pub const FALLO: u8 = 0x05;
    pub const LTK: u8 = 0x06;
    pub const IDENTIFICADOR_LTK: u8 = 0x07;
    pub const IRK: u8 = 0x08;
    pub const IDENTIDAD: u8 = 0x09;
    pub const CSRK: u8 = 0x0a;
    pub const PIDE_SEGURIDAD: u8 = 0x0b;
    pub const CLAVE_PUBLICA: u8 = 0x0c;
    pub const COMPROBACION_DH: u8 = 0x0d;
    pub const TECLA: u8 = 0x0e;
}

mod motivo {
    pub const CLAVE_ESCRITA: u8 = 0x01;
    pub const SIN_OOB: u8 = 0x02;
    pub const REQUISITOS: u8 = 0x03;
    pub const CONFIRMACION: u8 = 0x04;
    pub const NO_SOPORTADO: u8 = 0x05;
    pub const TAMANO: u8 = 0x06;
    pub const ORDEN: u8 = 0x07;
    pub const SIN_DETALLE: u8 = 0x08;
    pub const REPETIDO: u8 = 0x09;
    pub const PARAMETROS: u8 = 0x0a;
    pub const COMPROBACION_DH: u8 = 0x0b;
    pub const COMPARACION: u8 = 0x0c;
    pub const TRANSPORTE: u8 = 0x0e;
}

fn texto_motivo(m: u8) -> &'static str {
    match m {
        0x01 => "no se escribió la clave",
        0x02 => "no hay datos fuera de banda",
        0x03 => "los aparatos no alcanzan la seguridad que se pide",
        0x04 => "la confirmación no coincide (¿clave mal escrita?)",
        0x05 => "el otro no admite emparejarse",
        0x06 => "clave de cifrado demasiado corta",
        0x07 => "mensaje no soportado",
        0x09 => "demasiados intentos seguidos",
        0x0a => "parámetros inválidos",
        0x0b => "la comprobación de la clave no coincide",
        0x0c => "los números no coinciden",
        0x0d => "ya se está emparejando por BR/EDR",
        0x0e => "no se permite derivar la clave entre transportes",
        _ => "error sin especificar",
    }
}

const VINCULAR: u8 = 0x01;
const PROTEGIDO: u8 = 0x04;
const SEGURAS: u8 = 0x08;
const CT2: u8 = 0x20;

const DIST_LTK: u8 = 0x01;
const DIST_IRK: u8 = 0x02;
const DIST_CSRK: u8 = 0x04;
const DIST_ENLACE: u8 = 0x08;

const PLAZO_NS: i64 = 30_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Metodo {
    Directo,
    Comparar,
    /// Este lado muestra la clave.
    Mostrar,
    /// Este lado la escribe.
    Escribir,
}

/// La tabla 2.8 (parte H, 2.3.5.1): filas, la capacidad del otro; columnas, la
/// propia.
fn metodo(seguras: bool, propia: u8, otra: u8, iniciador: bool) -> Metodo {
    use Metodo::{Comparar as C, Directo as D, Escribir as E, Mostrar as M};
    let tabla: [[Metodo; 5]; 5] = if seguras {
        [
            [D, D, E, D, E],
            [D, C, E, D, C],
            [M, M, E, D, M],
            [D, D, D, D, D],
            [M, C, E, D, C],
        ]
    } else {
        [
            [D, D, E, D, E],
            [D, D, E, D, E],
            [M, M, E, D, M],
            [D, D, D, D, D],
            // Los dos con teclado y pantalla: muestra el que inicia.
            [M, M, E, D, if iniciador { M } else { E }],
        ]
    };
    tabla.get(usize::from(otra)).and_then(|f| f.get(usize::from(propia))).copied().unwrap_or(D)
}

/// Un emparejamiento en curso.
struct Sesion {
    iniciador: bool,
    bredr: bool,
    /// Lo pidió el usuario de este equipo.
    pedido: bool,
    preq: [u8; 7],
    pres: [u8; 7],
    seguras: bool,
    ct2: bool,
    vincular: bool,
    tamano: u8,
    metodo: Metodo,
    dist_iniciador: u8,
    dist_respondedor: u8,
    tk: [u8; 16],
    /// Falta que el usuario confirme o escriba.
    esperando: Option<Pregunta>,
    aprobado: bool,
    privada: [u8; 32],
    publica: [u8; 64],
    publica_otra: Option<[u8; 64]>,
    dhkey: [u8; 32],
    aleatorio: [u8; 16],
    aleatorio_otro: [u8; 16],
    confirmacion_otra: Option<[u8; 16]>,
    ronda: u8,
    clave: u32,
    mackey: [u8; 16],
    ltk: [u8; 16],
    comprobacion_otra: Option<[u8; 16]>,
    comprobado: bool,
    cifrado: bool,
    /// Claves que faltan por recibir.
    faltan: u8,
    recibido: Vinculo,
    vence: i64,
}

impl Drop for Sesion {
    fn drop(&mut self) {
        cripto::borrar(&mut self.tk);
        cripto::borrar(&mut self.privada);
        cripto::borrar(&mut self.dhkey);
        cripto::borrar(&mut self.mackey);
        cripto::borrar(&mut self.ltk);
    }
}

/// Lo que se sabe de un enlace LE (o del canal SMP de uno BR/EDR).
struct Par {
    /// La de identidad.
    direccion: Direccion,
    /// La que usó para conectar.
    aire: Direccion,
    central: bool,
    bredr: bool,
    /// Tipo de la clave de enlace BR/EDR en uso.
    clave_enlace: Option<ClaveEnlace>,
    nivel: Nivel,
    tamano_clave: u8,
    /// Con qué se está cifrando.
    cifrando_con: Option<(Nivel, u8)>,
}

/// Lo que hace falta para avanzar.
pub struct Marco<'a> {
    pub hci: &'a mut Hci,
    pub l2cap: &'a mut L2cap,
    pub vinculos: &'a mut Vinculos,
    pub ahora: i64,
}

pub struct Smp {
    pares: BTreeMap<u16, Par>,
    sesiones: BTreeMap<u16, Sesion>,
    pub eventos: VecDeque<EventoSeg>,
    pub capacidad: Capacidad,
    pub emparejable: bool,
    /// La dirección pública de este equipo.
    pub propia: [u8; 6],
    azar: Azar,
    /// Tras un fallo, hasta cuándo se rechaza y cuánto se espera la próxima.
    castigados: BTreeMap<Direccion, (i64, i64)>,
}

fn recortar(mut clave: [u8; 16], tamano: u8) -> [u8; 16] {
    for b in clave.iter_mut().skip(usize::from(tamano)) {
        *b = 0;
    }
    clave
}

fn siete(d: Direccion) -> [u8; 7] {
    let mut r = [0u8; 7];
    r[..6].copy_from_slice(&d.bytes);
    r[6] = d.tipo.le();
    r
}

fn dieciseis(d: &[u8]) -> Option<[u8; 16]> {
    d.get(..16)?.try_into().ok()
}

impl Smp {
    pub fn nuevo(azar: Azar) -> Smp {
        Smp {
            pares: BTreeMap::new(),
            sesiones: BTreeMap::new(),
            eventos: VecDeque::new(),
            capacidad: Capacidad::Nada,
            emparejable: false,
            propia: [0; 6],
            azar,
            castigados: BTreeMap::new(),
        }
    }

    pub fn agregar(&mut self, enlace: u16, direccion: Direccion, aire: Direccion, central: bool, bredr: bool) {
        self.pares.insert(
            enlace,
            Par {
                direccion,
                aire,
                central,
                bredr,
                clave_enlace: None,
                nivel: Nivel::Libre,
                tamano_clave: 0,
                cifrando_con: None,
            },
        );
    }

    pub fn quitar(&mut self, enlace: u16) {
        if let Some(s) = self.sesiones.remove(&enlace)
            && let Some(p) = self.pares.get(&enlace)
            && !s.bredr
        {
            let fallo = Err(String::from("se cerró la conexión a medio emparejar"));
            self.eventos.push_back(EventoSeg::Emparejado(p.direccion, fallo));
        }
        self.pares.remove(&enlace);
    }

    pub fn nivel(&self, enlace: u16) -> (Nivel, u8) {
        self.pares.get(&enlace).map_or((Nivel::Libre, 0), |p| (p.nivel, p.tamano_clave))
    }

    fn mandar(m: &mut Marco, enlace: u16, bredr: bool, datos: &[u8]) {
        let canal = if bredr { cid::SMP_BREDR } else { cid::SMP };
        m.l2cap.enviar_fijo(m.hci, enlace, canal, datos);
    }

    fn al_azar<const N: usize>(&self) -> [u8; N] {
        let mut r = [0u8; N];
        (self.azar)(&mut r);
        r
    }

    /// Un número de seis cifras sin sesgo.
    fn clave_al_azar(&self) -> u32 {
        loop {
            let n = u32::from_le_bytes(self.al_azar()) & 0x000f_ffff;
            if n < 1_000_000 {
                return n;
            }
        }
    }

    fn requisitos(&self) -> u8 {
        let protegido = if self.capacidad == Capacidad::Nada { 0 } else { PROTEGIDO };
        VINCULAR | SEGURAS | CT2 | protegido
    }

    fn sesion_nueva(&self, iniciador: bool, bredr: bool, pedido: bool, par: Direccion, ahora: i64) -> Sesion {
        Sesion {
            iniciador,
            bredr,
            pedido,
            preq: [0; 7],
            pres: [0; 7],
            seguras: false,
            ct2: false,
            vincular: false,
            tamano: 16,
            metodo: Metodo::Directo,
            dist_iniciador: 0,
            dist_respondedor: 0,
            tk: [0; 16],
            esperando: None,
            aprobado: false,
            privada: [0; 32],
            publica: [0; 64],
            publica_otra: None,
            dhkey: [0; 32],
            aleatorio: [0; 16],
            aleatorio_otro: [0; 16],
            confirmacion_otra: None,
            ronda: 0,
            clave: 0,
            mackey: [0; 16],
            ltk: [0; 16],
            comprobacion_otra: None,
            comprobado: false,
            cifrado: false,
            faltan: 0,
            recibido: Vinculo::nuevo(par),
            vence: ahora.saturating_add(PLAZO_NS),
        }
    }

    /// Cifra con la LTK guardada o empareja. `pedido`: lo pidió el usuario.
    pub fn asegurar(&mut self, m: &mut Marco, enlace: u16, nivel: Nivel, pedido: bool) {
        let Some(p) = self.pares.get_mut(&enlace) else { return };
        if p.bredr || self.sesiones.contains_key(&enlace) || p.cifrando_con.is_some() {
            return;
        }
        if !p.central {
            // El periférico solo puede pedirlo.
            let requisitos = self.requisitos();
            Smp::mandar(m, enlace, false, &[pdu::PIDE_SEGURIDAD, requisitos]);
            return;
        }
        let guardado = m.vinculos.buscar(p.direccion).and_then(|v| {
            let alcanza = match nivel {
                Nivel::Libre | Nivel::Cifrado => true,
                Nivel::Autenticado => v.autenticado,
                Nivel::Seguro => v.autenticado && v.seguro,
            };
            v.ltk.filter(|_| alcanza).map(|l| (l, v.autenticado, v.seguro))
        });
        match guardado {
            Some((l, autenticado, seguro)) => {
                let n = match (autenticado, seguro) {
                    (true, true) => Nivel::Seguro,
                    (true, false) => Nivel::Autenticado,
                    _ => Nivel::Cifrado,
                };
                p.cifrando_con = Some((n, l.tamano));
                let datos = juntar(&[&enlace.to_le_bytes(), &l.rand.to_le_bytes(), &l.ediv.to_le_bytes(), &l.clave]);
                m.hci.mandar(orden::LE_START_ENCRYPTION, &datos);
            }
            None => self.pedir_emparejamiento(m, enlace, pedido),
        }
    }

    /// Manda `Pairing_Request`.
    fn pedir_emparejamiento(&mut self, m: &mut Marco, enlace: u16, pedido: bool) {
        let Some(p) = self.pares.get(&enlace) else { return };
        let (direccion, bredr) = (p.direccion, p.bredr);
        let mut s = self.sesion_nueva(true, bredr, pedido, direccion, m.ahora);
        let propias = DIST_LTK | DIST_ENLACE;
        let suyas = DIST_LTK | DIST_IRK | DIST_CSRK | DIST_ENLACE;
        s.preq = [pdu::PEDIDO, self.capacidad as u8, 0, self.requisitos(), 16, propias, suyas];
        Smp::mandar(m, enlace, bredr, &s.preq);
        self.sesiones.insert(enlace, s);
    }

    /// Termina una sesión con fallo, avisando al otro si `avisar`.
    fn fallar(&mut self, m: &mut Marco, enlace: u16, razon: u8, avisar: bool) {
        let bredr = self.pares.get(&enlace).is_some_and(|p| p.bredr);
        if avisar {
            Smp::mandar(m, enlace, bredr, &[pdu::FALLO, razon]);
        }
        let habia = self.sesiones.remove(&enlace).is_some();
        let Some(p) = self.pares.get(&enlace) else { return };
        if habia {
            // Cada fallo seguido duplica la espera, hasta un minuto.
            let antes = self.castigados.get(&p.direccion).map_or(500_000_000, |c| c.1);
            let espera = antes.saturating_mul(2).min(60_000_000_000);
            self.castigados.insert(p.direccion, (m.ahora.saturating_add(espera), espera));
            if !bredr {
                let texto = format!("{} ({razon:#04x})", texto_motivo(razon));
                self.eventos.push_back(EventoSeg::Emparejado(p.direccion, Err(texto)));
                self.eventos.push_back(EventoSeg::Seguridad { enlace, fallo: true });
            }
        }
    }

    pub fn responder(&mut self, m: &mut Marco, d: Direccion, r: &Respuesta) -> bool {
        let Some((&enlace, _)) = self.pares.iter().find(|(h, p)| p.direccion == d && self.sesiones.contains_key(h))
        else {
            return false;
        };
        let Some(s) = self.sesiones.get_mut(&enlace) else { return false };
        let Some(p) = s.esperando.take() else { return false };
        match (p, r) {
            (Pregunta::Confirmar(_) | Pregunta::Autorizar, Respuesta::Si) => {
                s.aprobado = true;
                self.avanzar(m, enlace);
            }
            (Pregunta::Confirmar(_), _) => self.fallar(m, enlace, motivo::COMPARACION, true),
            (Pregunta::PedirClave, Respuesta::Clave(n)) if *n < 1_000_000 => {
                s.clave = *n;
                s.tk = u128::from(*n).to_le_bytes();
                s.aprobado = true;
                self.avanzar(m, enlace);
            }
            (Pregunta::PedirClave, _) => self.fallar(m, enlace, motivo::CLAVE_ESCRITA, true),
            _ => self.fallar(m, enlace, motivo::SIN_DETALLE, true),
        }
        true
    }

    /// Con los dos PDU de capacidades: el método y, si hace falta, la pregunta.
    fn elegir(&mut self, enlace: u16) -> Result<(), u8> {
        let capacidad = self.capacidad as u8;
        let Some(s) = self.sesiones.get_mut(&enlace) else { return Ok(()) };
        let otro = if s.iniciador { s.pres } else { s.preq };
        let (io, oob, requisitos) = (otro[1], otro[2], otro[3]);
        if io > 4 {
            return Err(motivo::PARAMETROS);
        }
        s.seguras = s.preq[3] & s.pres[3] & SEGURAS != 0;
        s.ct2 = s.preq[3] & s.pres[3] & CT2 != 0;
        s.vincular = s.preq[3] & s.pres[3] & VINCULAR != 0;
        s.tamano = s.preq[4].min(s.pres[4]);
        if !(7..=16).contains(&s.tamano) {
            return Err(motivo::TAMANO);
        }
        s.dist_iniciador = s.pres[5] & s.preq[5];
        s.dist_respondedor = s.pres[6] & s.preq[6];
        let pide_proteccion = (s.preq[3] | s.pres[3]) & PROTEGIDO != 0;
        // Sin datos fuera de banda de este lado, los del otro no sirven.
        if oob != 0 && !s.seguras && requisitos & PROTEGIDO == 0 {
            return Err(motivo::SIN_OOB);
        }
        s.metodo = if pide_proteccion { metodo(s.seguras, capacidad, io, s.iniciador) } else { Metodo::Directo };
        let direccion = s.recibido.direccion;
        let elegido = s.metodo;
        match elegido {
            Metodo::Mostrar => {
                let n = self.clave_al_azar();
                let Some(s) = self.sesiones.get_mut(&enlace) else { return Ok(()) };
                s.clave = n;
                s.tk = u128::from(n).to_le_bytes();
                s.aprobado = true;
                self.eventos.push_back(EventoSeg::Preguntar(direccion, Pregunta::Mostrar(n)));
            }
            Metodo::Escribir => {
                s.esperando = Some(Pregunta::PedirClave);
                self.eventos.push_back(EventoSeg::Preguntar(direccion, Pregunta::PedirClave));
            }
            // La comparación se pregunta cuando se sepa el número.
            Metodo::Comparar => {}
            Metodo::Directo => {
                if s.iniciador && s.pedido {
                    s.aprobado = true;
                } else {
                    s.esperando = Some(Pregunta::Autorizar);
                    self.eventos.push_back(EventoSeg::Preguntar(direccion, Pregunta::Autorizar));
                }
            }
        }
        Ok(())
    }

    fn confirmacion_heredada(&self, enlace: u16, aleatorio: &[u8; 16]) -> [u8; 16] {
        let (Some(s), Some(p)) = (self.sesiones.get(&enlace), self.pares.get(&enlace)) else { return [0; 16] };
        let propia = Direccion::nueva(self.propia, TipoDireccion::Publica);
        let (ia, ra) = if s.iniciador { (propia, p.aire) } else { (p.aire, propia) };
        cr::c1(&s.tk, aleatorio, &s.preq, &s.pres, ia.tipo.le(), &ia.bytes, ra.tipo.le(), &ra.bytes)
    }

    /// Direcciones de 7 bytes del que inicia y del que responde.
    fn direcciones(&self, enlace: u16) -> Option<([u8; 7], [u8; 7])> {
        let p = self.pares.get(&enlace)?;
        let propia = siete(Direccion::nueva(self.propia, TipoDireccion::Publica));
        let otra = siete(p.aire);
        Some(if self.sesiones.get(&enlace)?.iniciador { (propia, otra) } else { (otra, propia) })
    }

    /// El número de Secure Connections que confirma cada lado en la ronda.
    fn z(s: &Sesion) -> u8 {
        match s.metodo {
            Metodo::Mostrar | Metodo::Escribir => 0x80 | ((s.clave >> u32::from(s.ronda.min(19))) & 1) as u8,
            _ => 0,
        }
    }

    fn con_clave(s: &Sesion) -> bool {
        matches!(s.metodo, Metodo::Mostrar | Metodo::Escribir)
    }

    /// Manda lo que ya se pueda mandar según lo llegado y lo aprobado.
    fn avanzar(&mut self, m: &mut Marco, enlace: u16) {
        let Some(s) = self.sesiones.get(&enlace) else { return };
        let (iniciador, bredr, seguras, aprobado) = (s.iniciador, s.bredr, s.seguras, s.aprobado);
        if bredr {
            return;
        }
        if !seguras {
            // Heredado: el iniciador confirma primero; el otro, al oírlo.
            if aprobado && s.aleatorio == [0; 16] && (iniciador || s.confirmacion_otra.is_some()) {
                let r: [u8; 16] = self.al_azar();
                let c = self.confirmacion_heredada(enlace, &r);
                if let Some(s) = self.sesiones.get_mut(&enlace) {
                    s.aleatorio = r;
                }
                Smp::mandar(m, enlace, false, &juntar(&[&[pdu::CONFIRMACION], &c]));
            }
            return;
        }
        let Some(otra) = s.publica_otra else { return };
        if Smp::con_clave(s) {
            if !aprobado {
                return;
            }
            // Una ronda: el iniciador confirma; el otro, al oírlo.
            if s.aleatorio == [0; 16] && (iniciador || s.confirmacion_otra.is_some()) && s.ronda < 20 {
                let r: [u8; 16] = self.al_azar();
                let Some(s) = self.sesiones.get_mut(&enlace) else { return };
                s.aleatorio = r;
                let z = Smp::z(s);
                let x = |k: &[u8; 64]| <[u8; 32]>::try_from(&k[..32]).unwrap_or([0; 32]);
                let c = cr::f4(&x(&s.publica), &x(&otra), &r, z);
                Smp::mandar(m, enlace, false, &juntar(&[&[pdu::CONFIRMACION], &c]));
            }
        }
        // Comprobación de la clave DH.
        let Some(s) = self.sesiones.get(&enlace) else { return };
        let rondas_hechas = if Smp::con_clave(s) { s.ronda >= 20 } else { s.ronda >= 1 };
        if !rondas_hechas || !s.aprobado || s.comprobado {
            return;
        }
        let Some((a, b)) = self.direcciones(enlace) else { return };
        let Some(s) = self.sesiones.get_mut(&enlace) else { return };
        let r = if Smp::con_clave(s) { u128::from(s.clave).to_le_bytes() } else { [0; 16] };
        let (mio, suyo) = if s.iniciador { (s.preq, s.pres) } else { (s.pres, s.preq) };
        let (io_mio, io_suyo) = ([mio[1], mio[2], mio[3]], [suyo[1], suyo[2], suyo[3]]);
        if s.iniciador {
            if s.mackey == [0; 16] {
                (s.mackey, s.ltk) = cr::f5(&s.dhkey, &s.aleatorio, &s.aleatorio_otro, &a, &b);
                let e = cr::f6(&s.mackey, &s.aleatorio, &s.aleatorio_otro, &r, &io_mio, &a, &b);
                Smp::mandar(m, enlace, false, &juntar(&[&[pdu::COMPROBACION_DH], &e]));
            }
            let Some(eb) = s.comprobacion_otra else { return };
            let esperado = cr::f6(&s.mackey, &s.aleatorio_otro, &s.aleatorio, &r, &io_suyo, &b, &a);
            if !cripto::igual_constante(&esperado, &eb) {
                return self.fallar(m, enlace, motivo::COMPROBACION_DH, true);
            }
            s.comprobado = true;
            let ltk = recortar(s.ltk, s.tamano);
            let datos = juntar(&[&enlace.to_le_bytes(), &[0; 10], &ltk]);
            m.hci.mandar(orden::LE_START_ENCRYPTION, &datos);
        } else {
            let Some(ea) = s.comprobacion_otra else { return };
            (s.mackey, s.ltk) = cr::f5(&s.dhkey, &s.aleatorio_otro, &s.aleatorio, &a, &b);
            let esperado = cr::f6(&s.mackey, &s.aleatorio_otro, &s.aleatorio, &r, &io_suyo, &a, &b);
            if !cripto::igual_constante(&esperado, &ea) {
                return self.fallar(m, enlace, motivo::COMPROBACION_DH, true);
            }
            s.comprobado = true;
            let e = cr::f6(&s.mackey, &s.aleatorio, &s.aleatorio_otro, &r, &io_mio, &b, &a);
            Smp::mandar(m, enlace, false, &juntar(&[&[pdu::COMPROBACION_DH], &e]));
        }
    }

    /// El número de la comparación, cuando ya se cruzaron los aleatorios.
    fn preguntar_comparacion(&mut self, enlace: u16) {
        let Some(s) = self.sesiones.get_mut(&enlace) else { return };
        let Some(otra) = s.publica_otra else { return };
        let x = |k: &[u8; 64]| <[u8; 32]>::try_from(&k[..32]).unwrap_or([0; 32]);
        if s.metodo == Metodo::Comparar {
            let (u, v, na, nb) = if s.iniciador {
                (x(&s.publica), x(&otra), s.aleatorio, s.aleatorio_otro)
            } else {
                (x(&otra), x(&s.publica), s.aleatorio_otro, s.aleatorio)
            };
            let n = cr::g2(&u, &v, &na, &nb);
            let p = Pregunta::Confirmar(n);
            s.esperando = Some(p.clone());
            self.eventos.push_back(EventoSeg::Preguntar(s.recibido.direccion, p));
        }
    }

    fn generar_claves(&self) -> Option<([u8; 32], [u8; 64])> {
        for _ in 0..8 {
            let privada: [u8; 32] = self.al_azar();
            if let Some(publica) = cr::publica_p256(&privada) {
                return Some((privada, publica));
            }
        }
        None
    }

    /// Un PDU del canal SMP.
    pub fn recibir(&mut self, m: &mut Marco, enlace: u16, por_bredr: bool, datos: &[u8]) {
        let Some((&codigo, d)) = datos.split_first() else { return };
        let Some(par) = self.pares.get(&enlace) else { return };
        let (central, bredr, direccion) = (par.central, par.bredr, par.direccion);
        if por_bredr != bredr {
            return;
        }
        if let Some(s) = self.sesiones.get_mut(&enlace) {
            s.vence = m.ahora.saturating_add(PLAZO_NS);
        }
        match codigo {
            pdu::PEDIDO => self.pedido_llegado(m, enlace, datos),
            pdu::RESPUESTA => {
                let Some(s) = self.sesiones.get_mut(&enlace).filter(|s| s.iniciador && s.pres == [0; 7]) else {
                    return;
                };
                let Ok(pres) = <[u8; 7]>::try_from(datos) else {
                    return self.fallar(m, enlace, motivo::PARAMETROS, true);
                };
                s.pres = pres;
                if bredr {
                    return self.cruzar_respuesta(m, enlace);
                }
                if let Err(r) = self.elegir(enlace) {
                    return self.fallar(m, enlace, r, true);
                }
                let Some(s) = self.sesiones.get(&enlace) else { return };
                if s.seguras {
                    let Some((privada, publica)) = self.generar_claves() else {
                        return self.fallar(m, enlace, motivo::SIN_DETALLE, true);
                    };
                    if let Some(s) = self.sesiones.get_mut(&enlace) {
                        (s.privada, s.publica) = (privada, publica);
                        Smp::mandar(m, enlace, false, &juntar(&[&[pdu::CLAVE_PUBLICA], &publica]));
                    }
                } else {
                    self.avanzar(m, enlace);
                }
            }
            pdu::CLAVE_PUBLICA => self.publica_llegada(m, enlace, d),
            pdu::CONFIRMACION => {
                let (Some(s), Some(c)) = (self.sesiones.get_mut(&enlace), dieciseis(d)) else { return };
                s.confirmacion_otra = Some(c);
                if !s.seguras && s.iniciador {
                    // Heredado: con la del otro, se descubre el aleatorio.
                    let r = s.aleatorio;
                    Smp::mandar(m, enlace, false, &juntar(&[&[pdu::ALEATORIO], &r]));
                } else if s.seguras && s.iniciador {
                    if Smp::con_clave(s) {
                        let r = s.aleatorio;
                        Smp::mandar(m, enlace, false, &juntar(&[&[pdu::ALEATORIO], &r]));
                    } else {
                        let r: [u8; 16] = self.al_azar();
                        if let Some(s) = self.sesiones.get_mut(&enlace) {
                            s.aleatorio = r;
                        }
                        Smp::mandar(m, enlace, false, &juntar(&[&[pdu::ALEATORIO], &r]));
                    }
                } else {
                    self.avanzar(m, enlace);
                }
            }
            pdu::ALEATORIO => self.aleatorio_llegado(m, enlace, d),
            pdu::COMPROBACION_DH => {
                let (Some(s), Some(e)) = (self.sesiones.get_mut(&enlace), dieciseis(d)) else { return };
                s.comprobacion_otra = Some(e);
                self.avanzar(m, enlace);
            }
            pdu::FALLO => {
                let razon = d.first().copied().unwrap_or(motivo::SIN_DETALLE);
                self.fallar(m, enlace, razon, false);
            }
            pdu::LTK | pdu::IDENTIFICADOR_LTK | pdu::IRK | pdu::IDENTIDAD | pdu::CSRK => {
                self.clave_llegada(m, enlace, codigo, d)
            }
            pdu::PIDE_SEGURIDAD if central && !bredr => {
                let requisitos = d.first().copied().unwrap_or(0);
                let nivel = match (requisitos & PROTEGIDO != 0, requisitos & SEGURAS != 0) {
                    (true, true) => Nivel::Seguro,
                    (true, false) => Nivel::Autenticado,
                    _ => Nivel::Cifrado,
                };
                if m.vinculos.buscar(direccion).is_some() || self.emparejable {
                    // Sin capacidad de preguntar no se llega a autenticado.
                    let nivel = if self.capacidad == Capacidad::Nada { Nivel::Cifrado } else { nivel };
                    self.asegurar(m, enlace, nivel, false);
                } else {
                    Smp::mandar(m, enlace, false, &[pdu::FALLO, motivo::NO_SOPORTADO]);
                }
            }
            pdu::TECLA => {}
            _ => Smp::mandar(m, enlace, bredr, &[pdu::FALLO, motivo::ORDEN]),
        }
    }

    fn pedido_llegado(&mut self, m: &mut Marco, enlace: u16, datos: &[u8]) {
        let Some(p) = self.pares.get(&enlace) else { return };
        let (central, bredr, direccion) = (p.central, p.bredr, p.direccion);
        let razon = if central {
            Some(motivo::ORDEN)
        } else if self.castigados.get(&direccion).is_some_and(|c| m.ahora < c.0) {
            Some(motivo::REPETIDO)
        } else if datos.len() != 7 {
            Some(motivo::PARAMETROS)
        } else if !bredr && !self.emparejable && m.vinculos.buscar(direccion).is_none() {
            Some(motivo::NO_SOPORTADO)
        } else if bredr && !p.clave_enlace.is_some_and(|c| c.segura()) {
            // Solo se deriva de una clave P-256.
            Some(motivo::TRANSPORTE)
        } else {
            None
        };
        if let Some(r) = razon {
            return Smp::mandar(m, enlace, bredr, &[pdu::FALLO, r]);
        }
        let mut s = self.sesion_nueva(false, bredr, false, direccion, m.ahora);
        s.preq.copy_from_slice(datos);
        let dist_i = s.preq[5] & (DIST_LTK | DIST_IRK | DIST_CSRK | DIST_ENLACE);
        let dist_r = s.preq[6] & (DIST_LTK | DIST_ENLACE);
        s.pres = [pdu::RESPUESTA, self.capacidad as u8, 0, self.requisitos(), 16, dist_i, dist_r];
        let pres = s.pres;
        self.sesiones.insert(enlace, s);
        if bredr {
            Smp::mandar(m, enlace, true, &pres);
            return self.cruzar_respuesta(m, enlace);
        }
        if let Err(r) = self.elegir(enlace) {
            return self.fallar(m, enlace, r, true);
        }
        Smp::mandar(m, enlace, false, &pres);
    }

    /// Sobre BR/EDR no hay emparejamiento: la LTK sale de la clave de enlace y
    /// se pasa directo al reparto.
    fn cruzar_respuesta(&mut self, m: &mut Marco, enlace: u16) {
        let Some(clave) = self.pares.get(&enlace).and_then(|p| p.clave_enlace) else {
            return self.fallar(m, enlace, motivo::TRANSPORTE, true);
        };
        let Some(s) = self.sesiones.get_mut(&enlace) else { return };
        s.ct2 = s.preq[3] & s.pres[3] & CT2 != 0;
        s.tamano = s.preq[4].min(s.pres[4]).clamp(7, 16);
        s.seguras = true;
        s.vincular = true;
        s.dist_iniciador = s.pres[5] & s.preq[5];
        s.dist_respondedor = s.pres[6] & s.preq[6];
        s.ltk = cr::ltk_de_enlace(&clave.clave, s.ct2);
        s.metodo = if clave.autenticada() { Metodo::Comparar } else { Metodo::Directo };
        self.cifrada(m, enlace);
    }

    fn publica_llegada(&mut self, m: &mut Marco, enlace: u16, d: &[u8]) {
        let Some(s) = self.sesiones.get(&enlace).filter(|s| s.seguras && s.publica_otra.is_none()) else { return };
        let iniciador = s.iniciador;
        let Ok(otra) = <[u8; 64]>::try_from(d) else { return self.fallar(m, enlace, motivo::PARAMETROS, true) };
        let (privada, publica) = if iniciador {
            (s.privada, s.publica)
        } else {
            match self.generar_claves() {
                Some(c) => c,
                None => return self.fallar(m, enlace, motivo::SIN_DETALLE, true),
            }
        };
        // Devolver la clave propia sería un ataque por reflejo.
        let dhkey = (otra != publica).then(|| cr::acordar_p256(&privada, &otra)).flatten();
        let Some(dhkey) = dhkey else { return self.fallar(m, enlace, motivo::PARAMETROS, true) };
        let Some(s) = self.sesiones.get_mut(&enlace) else { return };
        (s.privada, s.publica, s.publica_otra, s.dhkey) = (privada, publica, Some(otra), dhkey);
        if !iniciador {
            Smp::mandar(m, enlace, false, &juntar(&[&[pdu::CLAVE_PUBLICA], &publica]));
            if !Smp::con_clave(s) {
                // Sin clave, confirma solo el que responde.
                let r: [u8; 16] = self.al_azar();
                let Some(s) = self.sesiones.get_mut(&enlace) else { return };
                s.aleatorio = r;
                let x = |k: &[u8; 64]| <[u8; 32]>::try_from(&k[..32]).unwrap_or([0; 32]);
                let c = cr::f4(&x(&publica), &x(&otra), &r, 0);
                Smp::mandar(m, enlace, false, &juntar(&[&[pdu::CONFIRMACION], &c]));
                return;
            }
        }
        self.avanzar(m, enlace);
    }

    fn aleatorio_llegado(&mut self, m: &mut Marco, enlace: u16, d: &[u8]) {
        let (Some(r), Some(s)) = (dieciseis(d), self.sesiones.get(&enlace)) else { return };
        if !s.seguras {
            let iniciador = s.iniciador;
            let esperada = s.confirmacion_otra;
            let calculada = self.confirmacion_heredada(enlace, &r);
            if esperada != Some(calculada) {
                return self.fallar(m, enlace, motivo::CONFIRMACION, true);
            }
            let Some(s) = self.sesiones.get_mut(&enlace) else { return };
            s.aleatorio_otro = r;
            let (mrand, srand) =
                if iniciador { (s.aleatorio, s.aleatorio_otro) } else { (s.aleatorio_otro, s.aleatorio) };
            s.ltk = recortar(cr::s1(&s.tk, &srand, &mrand), s.tamano);
            if iniciador {
                let datos = juntar(&[&enlace.to_le_bytes(), &[0; 10], &s.ltk]);
                m.hci.mandar(orden::LE_START_ENCRYPTION, &datos);
            } else {
                let propio = s.aleatorio;
                Smp::mandar(m, enlace, false, &juntar(&[&[pdu::ALEATORIO], &propio]));
            }
            return;
        }
        let Some(otra) = s.publica_otra else { return };
        let x = |k: &[u8; 64]| <[u8; 32]>::try_from(&k[..32]).unwrap_or([0; 32]);
        let (iniciador, con_clave, z) = (s.iniciador, Smp::con_clave(s), Smp::z(s));
        // Lo que el otro confirmó tiene que salir de lo que ahora descubre.
        if iniciador || con_clave {
            let calculada = cr::f4(&x(&otra), &x(&s.publica), &r, z);
            if !s.confirmacion_otra.is_some_and(|c| cripto::igual_constante(&c, &calculada)) {
                return self.fallar(m, enlace, motivo::CONFIRMACION, true);
            }
        }
        let Some(s) = self.sesiones.get_mut(&enlace) else { return };
        s.aleatorio_otro = r;
        if !iniciador {
            let propio = s.aleatorio;
            Smp::mandar(m, enlace, false, &juntar(&[&[pdu::ALEATORIO], &propio]));
        }
        if con_clave {
            s.ronda = s.ronda.saturating_add(1);
            if s.ronda < 20 {
                s.confirmacion_otra = None;
                s.aleatorio = [0; 16];
            }
        } else {
            s.ronda = 1;
            self.preguntar_comparacion(enlace);
        }
        self.avanzar(m, enlace);
    }

    /// `LE_Long_Term_Key_Request`: el central quiere cifrar.
    pub fn ltk_pedida(&mut self, m: &mut Marco, enlace: u16, datos: &[u8]) {
        // Aleatorio de 8 bytes y EDIV de 2.
        let rand = datos.get(..8).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes);
        let ediv = u16_en(datos, 8);
        let clave = match self.sesiones.get(&enlace) {
            Some(s) if rand == 0 && ediv == 0 && (s.comprobado || (!s.seguras && s.ltk != [0; 16])) => {
                Some(recortar(s.ltk, s.tamano))
            }
            _ => {
                let Some(p) = self.pares.get_mut(&enlace) else { return };
                let v = m.vinculos.buscar(p.direccion);
                let l = v.and_then(|v| v.ltk_propia).filter(|l| l.rand == rand && l.ediv == ediv);
                if let (Some(l), Some(v)) = (l, v) {
                    let n = match (v.autenticado, v.seguro) {
                        (true, true) => Nivel::Seguro,
                        (true, false) => Nivel::Autenticado,
                        _ => Nivel::Cifrado,
                    };
                    p.cifrando_con = Some((n, l.tamano));
                }
                l.map(|l| l.clave)
            }
        };
        match clave {
            Some(c) => m.hci.mandar(orden::LE_LTK_REPLY, &juntar(&[&enlace.to_le_bytes(), &c])),
            None => m.hci.mandar(orden::LE_LTK_NEG_REPLY, &enlace.to_le_bytes()),
        }
    }

    /// Cambió el cifrado de un enlace LE.
    pub fn cifrado(&mut self, m: &mut Marco, enlace: u16, bien: bool) {
        let Some(p) = self.pares.get_mut(&enlace) else { return };
        if !bien {
            p.cifrando_con = None;
            p.nivel = Nivel::Libre;
            if self.sesiones.contains_key(&enlace) {
                return self.fallar(m, enlace, motivo::SIN_DETALLE, false);
            }
            self.eventos.push_back(EventoSeg::Seguridad { enlace, fallo: true });
            return;
        }
        let (nivel, tamano) = match self.sesiones.get(&enlace) {
            Some(s) => {
                let autenticado = s.metodo != Metodo::Directo;
                let n = match (autenticado, s.seguras) {
                    (true, true) => Nivel::Seguro,
                    (true, false) => Nivel::Autenticado,
                    _ => Nivel::Cifrado,
                };
                (n, s.tamano)
            }
            None => p.cifrando_con.unwrap_or((Nivel::Cifrado, 16)),
        };
        (p.nivel, p.tamano_clave, p.cifrando_con) = (nivel, tamano, None);
        self.eventos.push_back(EventoSeg::Seguridad { enlace, fallo: false });
        if self.sesiones.get(&enlace).is_some_and(|s| !s.cifrado) {
            self.cifrada(m, enlace);
        }
    }

    /// El enlace ya está cifrado con la clave nueva: empieza el reparto, el que
    /// responde primero.
    fn cifrada(&mut self, m: &mut Marco, enlace: u16) {
        let Some(s) = self.sesiones.get_mut(&enlace) else { return };
        s.cifrado = true;
        let otros = if s.iniciador { s.dist_respondedor } else { s.dist_iniciador };
        // En Secure Connections la LTK no se reparte.
        s.faltan = otros & (DIST_IRK | DIST_CSRK) | if s.seguras { 0 } else { otros & DIST_LTK };
        if !s.iniciador || s.faltan == 0 {
            self.repartir(m, enlace);
        }
        self.guardar(m);
    }

    /// Manda las claves propias que se acordaron.
    fn repartir(&mut self, m: &mut Marco, enlace: u16) {
        let Some(s) = self.sesiones.get(&enlace) else { return };
        let mias = if s.iniciador { s.dist_iniciador } else { s.dist_respondedor };
        if s.seguras || mias & DIST_LTK == 0 {
            return;
        }
        let (tamano, bredr) = (s.tamano, s.bredr);
        let clave = recortar(self.al_azar(), tamano);
        let ediv = u16::from_le_bytes(self.al_azar());
        let rand = u64::from_le_bytes(self.al_azar());
        Smp::mandar(m, enlace, bredr, &juntar(&[&[pdu::LTK], &clave]));
        let id = juntar(&[&[pdu::IDENTIFICADOR_LTK], &ediv.to_le_bytes(), &rand.to_le_bytes()]);
        Smp::mandar(m, enlace, bredr, &id);
        if let Some(s) = self.sesiones.get_mut(&enlace) {
            s.recibido.ltk_propia = Some(Ltk { clave, ediv, rand, tamano });
        }
    }

    fn clave_llegada(&mut self, m: &mut Marco, enlace: u16, codigo: u8, d: &[u8]) {
        let Some(s) = self.sesiones.get_mut(&enlace).filter(|s| s.cifrado) else { return };
        match codigo {
            pdu::LTK => {
                if let Some(clave) = dieciseis(d) {
                    s.recibido.ltk = Some(Ltk { clave, ediv: 0, rand: 0, tamano: s.tamano });
                }
            }
            pdu::IDENTIFICADOR_LTK => {
                if let Some(l) = &mut s.recibido.ltk
                    && d.len() >= 10
                {
                    l.ediv = u16_en(d, 0);
                    l.rand = d.get(2..10).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes);
                    s.faltan &= !DIST_LTK;
                }
            }
            // Una IRK en ceros dice que no usa direcciones privadas.
            pdu::IRK => s.recibido.irk = dieciseis(d).filter(|k| *k != [0; 16]),
            pdu::IDENTIDAD => {
                if let (Some(&tipo), Some(bytes)) = (d.first(), d.get(1..7).and_then(|b| <[u8; 6]>::try_from(b).ok())) {
                    s.recibido.direccion = Direccion::nueva(bytes, TipoDireccion::de_le(tipo));
                    s.faltan &= !DIST_IRK;
                }
            }
            pdu::CSRK => {
                s.recibido.csrk_remota = dieciseis(d).map(|k| (k, 0));
                s.faltan &= !DIST_CSRK;
            }
            _ => {}
        }
        if s.faltan == 0 && s.iniciador {
            self.repartir(m, enlace);
        }
        self.guardar(m);
    }

    /// Guarda las sesiones que ya repartieron todo.
    fn guardar(&mut self, m: &mut Marco) {
        let listas: Vec<u16> = self.sesiones.iter().filter(|(_, s)| s.cifrado && s.faltan == 0).map(|(&e, _)| e).collect();
        for enlace in listas {
            let Some(s) = self.sesiones.remove(&enlace) else { continue };
            let Some(p) = self.pares.get_mut(&enlace) else { continue };
            let identidad = s.recibido.direccion;
            let antes = p.direccion;
            p.direccion = identidad;
            self.castigados.remove(&antes);
            if s.vincular
                && let Some(v) = m.vinculos.tomar(identidad)
            {
                let autenticado = s.metodo != Metodo::Directo;
                if s.seguras {
                    let l = Ltk { clave: recortar(s.ltk, s.tamano), ediv: 0, rand: 0, tamano: s.tamano };
                    (v.ltk, v.ltk_propia) = (Some(l), Some(l));
                } else {
                    (v.ltk, v.ltk_propia) = (s.recibido.ltk, s.recibido.ltk_propia);
                }
                v.irk = s.recibido.irk.or(v.irk);
                v.csrk_remota = s.recibido.csrk_remota.or(v.csrk_remota);
                if !s.bredr {
                    (v.autenticado, v.seguro) = (autenticado, s.seguras);
                    // La clave de BR/EDR derivada, si los dos la pidieron.
                    if s.seguras && s.preq[5] & s.pres[5] & DIST_ENLACE != 0 && v.enlace.is_none() {
                        let tipo = if autenticado { 0x08 } else { 0x07 };
                        v.enlace = Some(ClaveEnlace { clave: cr::enlace_de_ltk(&s.ltk, s.ct2), tipo });
                    }
                }
                self.eventos.push_back(EventoSeg::Vinculo(identidad));
            }
            if !s.bredr {
                self.eventos.push_back(EventoSeg::Emparejado(identidad, Ok(())));
            }
        }
    }

    /// Un enlace BR/EDR quedó cifrado: el central deriva las claves de LE si la
    /// de enlace es P-256.
    pub fn bredr_cifrado(&mut self, m: &mut Marco, enlace: u16, fijos: u64) {
        let Some(p) = self.pares.get_mut(&enlace) else { return };
        let v = m.vinculos.buscar(p.direccion);
        p.clave_enlace = v.and_then(|v| v.enlace);
        let ya = v.is_some_and(|v| v.ltk.is_some());
        let segura = p.clave_enlace.is_some_and(|c| c.segura());
        if p.central && segura && !ya && fijos & 0x80 != 0 && !self.sesiones.contains_key(&enlace) {
            self.pedir_emparejamiento(m, enlace, false);
        }
    }

    pub fn plazo(&self) -> Option<i64> {
        self.sesiones.values().map(|s| s.vence).min()
    }

    pub fn tic(&mut self, m: &mut Marco) {
        let vencidas: Vec<u16> =
            self.sesiones.iter().filter(|(_, s)| m.ahora >= s.vence).map(|(&e, _)| e).collect();
        for e in vencidas {
            // Tras 30 s sin respuesta no se manda nada más por el canal.
            self.fallar(m, e, motivo::SIN_DETALLE, false);
        }
    }
}
