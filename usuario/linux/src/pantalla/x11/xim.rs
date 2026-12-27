//! El método de entrada de X (XIM) que ven los programas de X11: se componen en
//! Nuvarok y aquí solo se les entrega lo escrito y lo compuesto a medias. No se
//! pide ninguna tecla: el programa las recibe como siempre. Transporte de X
//! versión 0.0 (mensajes de cliente y propiedades), según la especificación
//! «The X Input Method Protocol».

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::eprintln;

use super::cable::{Peticion, Suceso, Vista, mascara, pide, predefinido, suceso};
use super::gestor::{Espera, Gestor};

/// El nombre del servidor, que va en `XMODIFIERS=@im=`.
pub const NOMBRE: &str = "nuvarok";

const IDIOMAS: &str = "C,POSIX,en,es,fr,de,pt,it,ru,ja,ko,zh,ar,he,el,tr,pl,nl,sv,da,nb,nn,fi,cs,sk,hu,ro,bg,uk,be,sr,hr,sl,\
et,lv,lt,fa,hi,bn,ta,te,th,vi,id,ms,ca,eu,gl,is,ga,cy,mt,sq,mk,ka,hy,az,kk,uz,mn,km,lo,my,ne,si,am,sw,af,qu";

const MAXIMO_CLIENTES: usize = 256;
const MAXIMO_IC: usize = 1024;
/// Palabras que se leen de una propiedad con mensajes.
const LARGO: u32 = 16 * 1024;

mod op {
    pub const CONNECT: u8 = 1;
    pub const CONNECT_REPLY: u8 = 2;
    pub const DISCONNECT: u8 = 3;
    pub const DISCONNECT_REPLY: u8 = 4;
    pub const ERROR: u8 = 20;
    pub const OPEN: u8 = 30;
    pub const OPEN_REPLY: u8 = 31;
    pub const CLOSE: u8 = 32;
    pub const CLOSE_REPLY: u8 = 33;
    pub const ENCODING: u8 = 38;
    pub const ENCODING_REPLY: u8 = 39;
    pub const EXTENSION: u8 = 40;
    pub const EXTENSION_REPLY: u8 = 41;
    pub const SET_IM: u8 = 42;
    pub const SET_IM_REPLY: u8 = 43;
    pub const GET_IM: u8 = 44;
    pub const GET_IM_REPLY: u8 = 45;
    pub const CREATE_IC: u8 = 50;
    pub const CREATE_IC_REPLY: u8 = 51;
    pub const DESTROY_IC: u8 = 52;
    pub const DESTROY_IC_REPLY: u8 = 53;
    pub const SET_IC: u8 = 54;
    pub const SET_IC_REPLY: u8 = 55;
    pub const GET_IC: u8 = 56;
    pub const GET_IC_REPLY: u8 = 57;
    pub const SET_IC_FOCUS: u8 = 58;
    pub const UNSET_IC_FOCUS: u8 = 59;
    pub const SYNC: u8 = 61;
    pub const SYNC_REPLY: u8 = 62;
    pub const COMMIT: u8 = 63;
    pub const RESET_IC: u8 = 64;
    pub const RESET_IC_REPLY: u8 = 65;
    pub const PREEDIT_START: u8 = 73;
    pub const PREEDIT_DRAW: u8 = 75;
    pub const PREEDIT_DONE: u8 = 78;
}

/// `XIMPreeditCallbacks`.
const CON_AVISOS: u32 = 0x0002;
/// Nada|Nada, ninguno|ninguno y avisos|nada (bits de `Xlib.h`).
const ESTILOS: [u32; 3] = [0x0408, 0x0810, 0x0402];
/// `XIMUnderline`.
const SUBRAYADO: u32 = 0x0002;

/// Atributos de un contexto: (nombre, tipo del valor). El número es el lugar.
const ATRIBUTOS_IC: [(&str, u16); 18] = [
    ("inputStyle", 3),
    ("clientWindow", 5),
    ("focusWindow", 5),
    ("filterEvents", 3),
    ("preeditAttributes", 0x7fff),
    ("statusAttributes", 0x7fff),
    ("separatorofNestedList", 0),
    ("spotLocation", 12),
    ("fontSet", 13),
    ("area", 11),
    ("areaNeeded", 11),
    ("foreground", 3),
    ("background", 3),
    ("lineSpace", 3),
    ("colorMap", 3),
    ("stdColorMap", 3),
    ("backgroundPixmap", 3),
    ("cursor", 3),
];

#[derive(Default)]
struct Contexto {
    estilo: u32,
    ventana: u32,
    /// Caracteres de lo compuesto que el programa tiene pintados.
    pintados: u32,
}

#[derive(Default)]
struct DeXim {
    /// La ventana del programa a la que se le contesta.
    suya: u32,
    contextos: BTreeMap<u16, Contexto>,
    siguiente: u16,
    /// Para no acumular dos mensajes largos en la misma propiedad.
    turno: usize,
}

#[derive(Default)]
pub struct Xim {
    /// Por la ventana propia de cada conexión.
    clientes: BTreeMap<u32, DeXim>,
    /// (ventana propia, contexto) del que tiene el foco.
    foco: Option<(u32, u16)>,
}

fn palabra(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn larga(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn rellenar(v: &mut Vec<u8>) {
    v.resize(v.len().next_multiple_of(4), 0);
}

/// Un mensaje con su cabecera.
fn mensaje(codigo: u8, mut cuerpo: Vec<u8>) -> Vec<u8> {
    rellenar(&mut cuerpo);
    let mut v = alloc::vec![codigo, 0];
    palabra(&mut v, u16::try_from(cuerpo.len() / 4).unwrap_or(u16::MAX));
    v.extend_from_slice(&cuerpo);
    v
}

fn pares(a: u16, b: u16) -> Vec<u8> {
    let mut v = Vec::new();
    palabra(&mut v, a);
    palabra(&mut v, b);
    v
}

/// En «compound text»: lo que no es Latin-1 va en un tramo UTF-8.
fn compuesto(texto: &str) -> Vec<u8> {
    if texto.chars().all(|c| matches!(c, '\t' | '\n' | ' '..='~' | '\u{a0}'..='\u{ff}')) {
        return texto.chars().map(|c| c as u32 as u8).collect();
    }
    let mut v = b"\x1b%G".to_vec();
    v.extend_from_slice(texto.as_bytes());
    v.extend_from_slice(b"\x1b%@");
    v
}

/// La definición de un atributo en `OPEN_REPLY`.
fn definicion(v: &mut Vec<u8>, id: u16, tipo: u16, nombre: &str) {
    palabra(v, id);
    palabra(v, tipo);
    palabra(v, nombre.len() as u16);
    v.extend_from_slice(nombre.as_bytes());
    rellenar(v);
}

/// Los atributos de `CREATE_IC` y `SET_IC_VALUES`.
fn leer_atributos(c: &mut Contexto, datos: &[u8]) {
    let v = Vista(datos);
    let mut en = 0;
    while en + 4 <= datos.len() {
        let (id, largo) = (v.u16(en), usize::from(v.u16(en + 2)));
        if largo >= 4 {
            match id {
                0 => c.estilo = v.u32(en + 4),
                1 => c.ventana = v.u32(en + 4),
                _ => {}
            }
        }
        en += 4 + largo.next_multiple_of(4);
    }
}

impl Gestor {
    /// Se anuncia como método de entrada en la raíz.
    pub(super) fn xim_anunciar(&mut self, raiz: u32) {
        let a = self.atomos;
        self.cable.hacer(Peticion::nueva(pide::PONER_DUENO, 0).u32(self.propia).u32(a.xim_servidor).u32(0));
        // Modo 1: delante de los que haya.
        let p = Peticion::nueva(pide::PONER_PROPIEDAD, 1).u32(raiz).u32(a.xim_servidores).u32(predefinido::ATOMO);
        self.cable.hacer(p.u8(32).u8(0).u16(0).u32(1).u32(a.xim_servidor));
    }

    /// La respuesta a `LOCALES` o `TRANSPORT`; `false` si piden otra cosa.
    pub(super) fn xim_seleccion(&mut self, pedidor: u32, destino: u32, propiedad: u32) -> bool {
        let a = self.atomos;
        let texto = if destino == a.locales {
            alloc::format!("@locale={IDIOMAS}")
        } else if destino == a.transport {
            String::from("@transport=X/")
        } else {
            return false;
        };
        self.cable.propiedad8(pedidor, propiedad, destino, texto.as_bytes());
        true
    }

    /// Los mensajes de cliente del protocolo; `false` si no es uno.
    pub(super) fn xim_mensaje(&mut self, formato: u8, v: Vista<'_>) -> bool {
        let a = self.atomos;
        let (ventana, tipo) = (v.u32(4), v.u32(8));
        if tipo == a.xim_xconnect && formato == 32 {
            if self.xim.clientes.len() < MAXIMO_CLIENTES {
                let suya = v.u32(12);
                let propia = self.cable.crear_ventana(mascara::PROPIEDAD);
                self.xim.clientes.insert(propia, DeXim { suya, ..DeXim::default() });
                // Versión 0.0; hasta 20 bytes en el mensaje, lo demás por propiedad.
                let s = Suceso::nuevo(suceso::MENSAJE, 32).u32(4, suya).u32(8, a.xim_xconnect);
                self.cable.mandar_suceso(suya, 0, &s.u32(12, propia).u32(16, 0).u32(20, 0).u32(24, 20));
            }
            return true;
        }
        if tipo != a.xim_protocol && tipo != a.xim_moredata {
            return false;
        }
        if !self.xim.clientes.contains_key(&ventana) {
            return true;
        }
        if formato == 8 {
            self.xim_datos(ventana, v.trozo(12, 20));
        } else if formato == 32 {
            self.cable.leer_propiedad(ventana, v.u32(16), LARGO, true, Espera::Xim(ventana));
        }
        true
    }

    /// Uno o más mensajes seguidos.
    pub(super) fn xim_datos(&mut self, ventana: u32, mut datos: &[u8]) {
        while datos.len() >= 4 {
            let v = Vista(datos);
            let (codigo, largo) = (v.u8(0), 4 + usize::from(v.u16(2)) * 4);
            // El relleno de un mensaje de cliente.
            if codigo == 0 {
                return;
            }
            let Some(cuerpo) = datos.get(4..largo) else {
                eprintln!("linux: xim: mensaje cortado ({})", codigo);
                return;
            };
            self.xim_pedido(ventana, codigo, cuerpo);
            datos = &datos[largo..];
        }
    }

    fn xim_pedido(&mut self, ventana: u32, codigo: u8, cuerpo: &[u8]) {
        let v = Vista(cuerpo);
        let (im, ic) = (v.u16(0), v.u16(2));
        match codigo {
            op::CONNECT => {
                if v.u8(0) != b'l' {
                    eprintln!("linux: xim: un cliente con otro orden de bytes no se atiende");
                    return;
                }
                self.xim_enviar(ventana, mensaje(op::CONNECT_REPLY, pares(1, 0)));
            }
            op::DISCONNECT => {
                self.xim_enviar(ventana, mensaje(op::DISCONNECT_REPLY, Vec::new()));
                self.xim_olvidar(ventana);
                self.cable.destruir_ventana(ventana);
            }
            op::OPEN => {
                let mut de_im = Vec::new();
                definicion(&mut de_im, 0, 10, "queryInputStyle");
                let mut de_ic = Vec::new();
                for (i, (nombre, tipo)) in ATRIBUTOS_IC.iter().enumerate() {
                    definicion(&mut de_ic, i as u16, *tipo, nombre);
                }
                let mut r = pares(1, de_im.len() as u16);
                r.extend_from_slice(&de_im);
                r.extend_from_slice(&pares(de_ic.len() as u16, 0));
                r.extend_from_slice(&de_ic);
                self.xim_enviar(ventana, mensaje(op::OPEN_REPLY, r));
            }
            op::CLOSE => self.xim_enviar(ventana, mensaje(op::CLOSE_REPLY, pares(im, 0))),
            op::ENCODING => {
                // Nombres con su largo en un byte.
                let nombres = v.trozo(4, usize::from(v.u16(2)));
                let (mut en, mut i, mut elegido) = (0, 0u16, u16::MAX);
                while let Some(n) = nombres.get(en) {
                    let n = usize::from(*n);
                    if nombres.get(en + 1..en + 1 + n) == Some(b"COMPOUND_TEXT") {
                        elegido = i;
                        break;
                    }
                    en += 1 + n;
                    i = i.saturating_add(1);
                }
                let mut r = pares(im, 0);
                r.extend_from_slice(&pares(elegido, 0));
                self.xim_enviar(ventana, mensaje(op::ENCODING_REPLY, r));
            }
            op::EXTENSION => self.xim_enviar(ventana, mensaje(op::EXTENSION_REPLY, pares(im, 0))),
            op::SET_IM => self.xim_enviar(ventana, mensaje(op::SET_IM_REPLY, pares(im, 0))),
            op::GET_IM => {
                let mut estilos = pares(ESTILOS.len() as u16, 0);
                ESTILOS.iter().for_each(|e| larga(&mut estilos, *e));
                let mut lista = pares(0, estilos.len() as u16);
                lista.extend_from_slice(&estilos);
                let mut r = pares(im, lista.len() as u16);
                r.extend_from_slice(&lista);
                self.xim_enviar(ventana, mensaje(op::GET_IM_REPLY, r));
            }
            op::CREATE_IC => {
                let Some(c) = self.xim.clientes.get_mut(&ventana) else { return };
                if c.contextos.len() >= MAXIMO_IC {
                    return;
                }
                c.siguiente = c.siguiente.wrapping_add(1).max(1);
                let id = c.siguiente;
                let mut nuevo = Contexto::default();
                leer_atributos(&mut nuevo, v.trozo(4, usize::from(v.u16(2))));
                c.contextos.insert(id, nuevo);
                self.xim_enviar(ventana, mensaje(op::CREATE_IC_REPLY, pares(im, id)));
            }
            op::SET_IC => {
                let datos = v.trozo(8, usize::from(v.u16(4)));
                if let Some(x) = self.xim.clientes.get_mut(&ventana).and_then(|c| c.contextos.get_mut(&ic)) {
                    leer_atributos(x, datos);
                }
                self.xim_enviar(ventana, mensaje(op::SET_IC_REPLY, pares(im, ic)));
            }
            op::GET_IC => {
                let pedidos = v.trozo(6, usize::from(v.u16(4)));
                let x = self.xim.clientes.get(&ventana).and_then(|c| c.contextos.get(&ic));
                let mut lista = Vec::new();
                for p in pedidos.chunks_exact(2) {
                    let id = u16::from_le_bytes([p[0], p[1]]);
                    let valor = match id {
                        0 => x.map_or(0, |x| x.estilo),
                        1 => x.map_or(0, |x| x.ventana),
                        // `KeyPressMask`.
                        3 => 1,
                        _ => 0,
                    };
                    lista.extend_from_slice(&pares(id, 4));
                    larga(&mut lista, valor);
                }
                let mut r = pares(im, ic);
                r.extend_from_slice(&pares(lista.len() as u16, 0));
                r.extend_from_slice(&lista);
                self.xim_enviar(ventana, mensaje(op::GET_IC_REPLY, r));
            }
            op::DESTROY_IC => {
                if let Some(c) = self.xim.clientes.get_mut(&ventana) {
                    c.contextos.remove(&ic);
                }
                if self.xim.foco == Some((ventana, ic)) {
                    self.xim.foco = None;
                }
                self.xim_enviar(ventana, mensaje(op::DESTROY_IC_REPLY, pares(im, ic)));
            }
            op::SET_IC_FOCUS => self.xim.foco = Some((ventana, ic)),
            op::UNSET_IC_FOCUS => {
                if self.xim.foco == Some((ventana, ic)) {
                    self.xim.foco = None;
                }
            }
            op::RESET_IC => {
                if let Some(x) = self.xim.clientes.get_mut(&ventana).and_then(|c| c.contextos.get_mut(&ic)) {
                    x.pintados = 0;
                }
                let mut r = pares(im, ic);
                r.extend_from_slice(&pares(0, 0));
                self.xim_enviar(ventana, mensaje(op::RESET_IC_REPLY, r));
            }
            op::SYNC => self.xim_enviar(ventana, mensaje(op::SYNC_REPLY, pares(im, ic))),
            op::ERROR => eprintln!("linux: xim: el programa contestó con el error {}", v.u16(6)),
            _ => {}
        }
    }

    fn xim_enviar(&mut self, ventana: u32, datos: Vec<u8>) {
        let a = self.atomos;
        let Some(c) = self.xim.clientes.get_mut(&ventana) else { return };
        let suya = c.suya;
        if datos.len() <= 20 {
            let mut s = Suceso::nuevo(suceso::MENSAJE, 8).u32(4, suya).u32(8, a.xim_protocol);
            if let Some(d) = s.0.get_mut(12..12 + datos.len()) {
                d.copy_from_slice(&datos);
            }
            self.cable.mandar_suceso(suya, 0, &s);
            return;
        }
        c.turno = (c.turno + 1) % 4;
        let propiedad = [a.xim_dato0, a.xim_dato1, a.xim_dato2, a.xim_dato3][c.turno];
        let Ok(largo) = u32::try_from(datos.len()) else { return };
        // Modo 2: al final de lo que haya; el programa la borra al leerla.
        let p = Peticion::nueva(pide::PONER_PROPIEDAD, 2).u32(suya).u32(propiedad).u32(predefinido::CADENA);
        self.cable.hacer(p.u8(8).u8(0).u16(0).u32(largo).bytes(&datos));
        let s = Suceso::nuevo(suceso::MENSAJE, 32).u32(4, suya).u32(8, a.xim_protocol);
        self.cable.mandar_suceso(suya, 0, &s.u32(12, largo).u32(16, propiedad));
    }

    /// El programa destruyó su ventana sin despedirse.
    pub(super) fn xim_olvidar_de(&mut self, suya: u32) {
        let propias: Vec<u32> = self.xim.clientes.iter().filter(|c| c.1.suya == suya).map(|c| *c.0).collect();
        for p in propias {
            self.xim_olvidar(p);
            self.cable.destruir_ventana(p);
        }
    }

    pub(super) fn xim_olvidar(&mut self, ventana: u32) {
        self.xim.clientes.remove(&ventana);
        if self.xim.foco.is_some_and(|f| f.0 == ventana) {
            self.xim.foco = None;
        }
    }

    /// El contexto con el foco, si es del mismo programa que la ventana `w`.
    fn xim_de(&self, w: u32) -> Option<(u32, u16)> {
        let (ventana, ic) = self.xim.foco?;
        let x = self.xim.clientes.get(&ventana)?.contextos.get(&ic)?;
        let de_quien = !self.cable.bienvenida?.mascara;
        (x.ventana & de_quien == w & de_quien).then_some((ventana, ic))
    }

    /// Entrega texto ya escrito; `false` si ese programa no usa XIM.
    pub(super) fn xim_escribir(&mut self, w: u32, texto: &str) -> bool {
        let Some((ventana, ic)) = self.xim_de(w) else { return false };
        self.xim_pintar(ventana, ic, "");
        let b = compuesto(texto);
        let mut r = pares(1, ic);
        // `XLookupChars`.
        r.extend_from_slice(&pares(0x0002, b.len() as u16));
        r.extend_from_slice(&b);
        self.xim_enviar(ventana, mensaje(op::COMMIT, r));
        true
    }

    /// Lo compuesto a medias, para quien lo pinta en su sitio.
    pub(super) fn xim_preedicion(&mut self, w: u32, texto: &str) {
        if let Some((ventana, ic)) = self.xim_de(w) {
            self.xim_pintar(ventana, ic, texto);
        }
    }

    fn xim_pintar(&mut self, ventana: u32, ic: u16, texto: &str) {
        let Some(x) = self.xim.clientes.get_mut(&ventana).and_then(|c| c.contextos.get_mut(&ic)) else { return };
        let ahora = texto.chars().take(256).count() as u32;
        let antes = x.pintados;
        if x.estilo & CON_AVISOS == 0 || (antes == 0 && ahora == 0) {
            return;
        }
        x.pintados = ahora;
        let texto: String = texto.chars().take(256).collect();
        if antes == 0 {
            self.xim_enviar(ventana, mensaje(op::PREEDIT_START, pares(1, ic)));
        }
        let mut r = pares(1, ic);
        // Cursor al final; se cambia todo lo que había.
        larga(&mut r, ahora);
        larga(&mut r, 0);
        larga(&mut r, antes);
        // Sin texto ni marcas.
        larga(&mut r, if ahora == 0 { 3 } else { 0 });
        let b = if ahora == 0 { Vec::new() } else { compuesto(&texto) };
        palabra(&mut r, b.len() as u16);
        r.extend_from_slice(&b);
        rellenar(&mut r);
        palabra(&mut r, (ahora * 4) as u16);
        palabra(&mut r, 0);
        for _ in 0..ahora {
            larga(&mut r, SUBRAYADO);
        }
        self.xim_enviar(ventana, mensaje(op::PREEDIT_DRAW, r));
        if ahora == 0 {
            self.xim_enviar(ventana, mensaje(op::PREEDIT_DONE, pares(1, ic)));
        }
    }
}
