//! `wl_seat`: el teclado con su mapa XKB de la distribución elegida, el
//! puntero, su imagen y la captura del ratón. Todo llega de las ventanas del
//! escritorio, que ya puso el foco y se quedó con sus atajos.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::configuracion::Configuracion;
use entorno::terminal::Tecla;
use entorno::ventanas::{captura, cursor};
use nv::tiempo::Instante;
use nv::{Memoria, eprintln};

use super::cable::{Args, Fallo, Mensaje, error};
use super::servidor::{Cliente, Que, Servidor};
use super::superficie::{self, Caja, Papel};
use super::tubos::Fijo;
use crate::archivo::{Abierto, o};

/// Posición HID → código de evdev, desde el uso 0x04.
#[rustfmt::skip]
const EVDEV: [u8; 100] = [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
    2, 3, 4, 5, 6, 7, 8, 9, 10, 11,
    28, 1, 14, 15, 57, 12, 13, 26, 27, 43, 43, 39, 40, 41, 51, 52, 53, 58,
    59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88,
    99, 70, 119, 110, 102, 104, 111, 107, 109, 106, 105, 108, 103,
    69, 98, 55, 74, 78, 96, 79, 80, 81, 75, 76, 77, 71, 72, 73, 82, 83, 86, 127, 116, 117,
];
/// Los modificadores, desde el uso 0xe0.
const MODIFICADORES: [u8; 8] = [29, 42, 56, 125, 97, 54, 100, 126];

const BLOQ_MAYUS: u32 = 58;
const BLOQ_NUM: u32 = 69;

fn evdev(uso: u16) -> Option<u32> {
    match uso {
        // `teclado::especiales::multimedia`: reproducir, detener, anterior y siguiente.
        0xe8 => Some(164),
        0xe9 => Some(166),
        0xea => Some(165),
        0xeb => Some(163),
        0x04..=0x67 => EVDEV.get(usize::from(uso - 4)).map(|c| u32::from(*c)),
        0xe0..=0xe7 => MODIFICADORES.get(usize::from(uso - 0xe0)).map(|c| u32::from(*c)),
        _ => None,
    }
}

/// Una restricción de `zwp_pointer_constraints_v1`.
#[derive(Clone, Copy, Debug)]
pub struct Restriccion {
    superficie: u32,
    fijar: bool,
    una_vez: bool,
    gastada: bool,
}

#[derive(Default)]
pub struct Asiento {
    configuracion: Option<Configuracion>,
    distribucion: String,
    fisico: String,
    /// Los caracteres puestos en las teclas libres del mapa, para quien no
    /// atiende `text-input`, y la siguiente que se pisa.
    extras: Vec<char>,
    siguiente_extra: usize,
    /// Cambiaron las teclas libres: hay que armar el mapa de nuevo.
    rehacer: bool,
    /// La alt derecha es AltGr en la distribución puesta.
    altgr: bool,
    mapa: Option<(Arc<Abierto>, u32)>,
    /// Teclas apretadas, en códigos de evdev.
    apretadas: Vec<u32>,
    bloqueos: u32,
    avisados: (u32, u32),
    /// Cliente y superficie con el teclado.
    pub teclado: Option<(u64, u32)>,
    /// Cliente y superficie bajo el puntero.
    pub puntero: Option<(u64, u32)>,
    /// Dónde está dentro de ella.
    posicion: (i32, i32),
    botones: u32,
    /// El puntero que puso el cliente con `set_cursor`: superficie (o ninguna).
    imagen: Option<(u64, Option<u32>)>,
}

fn milisegundos() -> u32 {
    (Instante::ahora().como_ns() / 1_000_000) as u32
}

/// La distribución puesta: la que se cambió con el atajo, si es una
/// distribución (un método de entrada no cambia las letras), o la elegida.
fn puesta(c: &Configuracion) -> Result<(String, String), entorno::Fallo> {
    let activa = c.leer("teclado.activa")?;
    let distribucion = if teclado::existe(&activa) { activa } else { c.leer("teclado.distribucion")? };
    Ok((distribucion, c.leer("teclado.fisico")?))
}

impl Asiento {
    pub fn nuevo(configuracion: Option<Configuracion>) -> Asiento {
        // Bloq Num empieza puesto, como en la consola de Nuvarok.
        let mut a = Asiento { configuracion, bloqueos: 16, ..Asiento::default() };
        a.cargar_mapa();
        a
    }

    /// `true` si la distribución cambió.
    fn cargar_mapa(&mut self) -> bool {
        let (distribucion, fisico) = match self.configuracion.as_ref().map(puesta) {
            Some(Ok(d)) => d,
            Some(Err(f)) => {
                eprintln!("linux: wayland: no se pudo leer la distribución del teclado: {}", f);
                (String::from("latinoamericano"), String::new())
            }
            None => (String::from("latinoamericano"), String::new()),
        };
        if self.mapa.is_some() && !self.rehacer && distribucion == self.distribucion && fisico == self.fisico {
            return false;
        }
        let mut texto = teclado::xkb::mapa(&distribucion, &fisico, &self.extras);
        texto.push('\0');
        match Fijo::nuevo(texto.as_bytes()) {
            Ok(f) => {
                self.mapa = Some((Abierto::nuevo(Arc::new(f), o::SOLO_LEER, None), texto.len() as u32));
                self.altgr = teclado::tiene_altgr(&distribucion);
                self.distribucion = distribucion;
                self.fisico = fisico;
                self.rehacer = false;
                true
            }
            Err(e) => {
                eprintln!("linux: wayland: no se pudo preparar el mapa del teclado: {}", e.nombre());
                false
            }
        }
    }

    /// Los modificadores apretados y los bloqueos, en los bits del núcleo de XKB.
    fn modificadores(&self) -> (u32, u32) {
        let ingles = !self.altgr;
        let bits = self.apretadas.iter().fold(0, |m, &t| {
            m | match t {
                42 | 54 => 1,
                29 | 97 => 4,
                56 => 8,
                // Alt Gr es el quinto modificador fuera del teclado inglés.
                100 if ingles => 8,
                100 => 128,
                125 | 126 => 64,
                _ => 0,
            }
        });
        (bits, self.bloqueos)
    }

}

/// La superficie del árbol de `raiz` que está en `(x, y)` (de la raíz) y el
/// punto dentro de ella.
fn bajo(c: &Cliente, raiz: u32, x: i32, y: i32) -> Option<(u32, i32, i32)> {
    let mut r = None;
    superficie::recorrer(&c.superficies, raiz, &mut |id, sup, sx, sy| {
        let (lx, ly) = (x.saturating_sub(sx), y.saturating_sub(sy));
        if sup.acepta(lx, ly) {
            r = Some((id, lx, ly));
        }
    });
    r
}

impl Servidor {
    /// `actual` es el cliente que se atiende, que está fuera de la tabla.
    pub fn releer_teclado(&mut self, actual: &mut Cliente) {
        if !self.asiento.cargar_mapa() {
            return;
        }
        let Some((mapa, largo)) = self.asiento.mapa.clone() else { return };
        for c in self.clientes.values_mut().chain([actual]) {
            for (t, _) in c.los_que(|q| matches!(q, Que::Teclado)) {
                c.enviar_con(Mensaje::nuevo(t, 0).u32(1).u32(largo), alloc::vec![mapa.clone()]);
            }
        }
    }

    pub fn presentar_teclado(&mut self, c: &mut Cliente, id: u32, version: u32) {
        if let Some((mapa, largo)) = &self.asiento.mapa {
            c.enviar_con(Mensaje::nuevo(id, 0).u32(1).u32(*largo), alloc::vec![mapa.clone()]);
        }
        if version >= 4 {
            c.enviar(Mensaje::nuevo(id, 5).i32(25).i32(400));
        }
        if let Some((cliente, s)) = self.asiento.teclado
            && cliente == c.id
        {
            self.entrar_teclado(c, &[id], s);
        }
    }

    fn entrar_teclado(&mut self, c: &mut Cliente, teclados: &[u32], s: u32) {
        let serie = self.serie();
        let (bits, bloqueos) = self.asiento.modificadores();
        for &t in teclados {
            c.enviar(Mensaje::nuevo(t, 1).u32(serie).u32(s).arreglo(&self.asiento.apretadas));
            c.enviar(Mensaje::nuevo(t, 4).u32(serie).u32(bits).u32(0).u32(bloqueos).u32(0));
        }
    }

    /// Pasa el teclado a `s` (de este cliente) o lo suelta.
    fn mover_teclado(&mut self, c: &mut Cliente, s: Option<u32>) {
        let nuevo = s.map(|s| (c.id, s));
        if self.asiento.teclado == nuevo {
            return;
        }
        // Cada ventana tiene su canal: el foco nuevo puede leerse antes de que
        // el otro cliente sepa que perdió el suyo.
        if s.is_some()
            && let Some((otro, _)) = self.asiento.teclado
            && otro != c.id
        {
            self.asiento.apretadas.clear();
            self.con_cliente(otro, |s, d| s.mover_teclado(d, None));
        }
        let teclados: Vec<u32> = c.los_que(|q| matches!(q, Que::Teclado)).iter().map(|t| t.0).collect();
        if let Some((cliente, vieja)) = self.asiento.teclado
            && cliente == c.id
        {
            let serie = self.serie();
            for &t in &teclados {
                c.enviar(Mensaje::nuevo(t, 2).u32(serie).u32(vieja));
            }
            self.texto_enfocado(c, vieja, false);
            self.asiento.teclado = None;
        }
        if let Some(s) = s {
            // La selección se ofrece antes de `enter`.
            self.ofrecer_seleccion(c);
            self.asiento.teclado = nuevo;
            self.entrar_teclado(c, &teclados, s);
            self.texto_enfocado(c, s, true);
        }
    }

    fn texto_enfocado(&mut self, c: &mut Cliente, s: u32, entra: bool) {
        for (t, _) in c.los_que(|q| matches!(q, Que::Texto(_))) {
            c.enviar(Mensaje::nuevo(t, if entra { 0 } else { 1 }).u32(s));
        }
    }

    /// El menú de arriba que se quedó con el teclado, o la ventana `s`.
    fn destino_del_teclado(&self, c: &Cliente, s: u32) -> u32 {
        self.ventanas
            .iter()
            .rev()
            .filter(|v| v.cliente == c.id && v.popup)
            .map(|v| v.superficie)
            .find(|p| c.popups.get(p).is_some_and(|p| p.agarra && !p.terminado))
            .unwrap_or(s)
    }

    /// La ventana `s` ganó o perdió el foco del escritorio.
    pub fn foco(&mut self, c: &mut Cliente, s: u32, si: bool) {
        if si {
            let destino = self.destino_del_teclado(c, s);
            self.mover_teclado(c, Some(destino));
        } else if self.asiento.teclado.is_some_and(|t| t.0 == c.id) && !self.ventanas.iter().any(|v| v.cliente == c.id && v.foco) {
            // Con otra ventana suya enfocada, el teclado ya pasó a ella.
            // Las que se soltaron mientras estaba fuera no llegan.
            self.asiento.apretadas.clear();
            self.mover_teclado(c, None);
        }
    }

    /// Un menú apareció o se fue.
    pub fn reenfocar(&mut self, c: &mut Cliente) {
        let Some(s) = self.ventanas.iter().find(|v| v.cliente == c.id && v.foco && !v.popup).map(|v| v.superficie) else { return };
        let destino = self.destino_del_teclado(c, s);
        self.mover_teclado(c, Some(destino));
    }

    fn enviar_tecla(&mut self, c: &mut Cliente, codigo: u32, apretada: bool) {
        let serie = self.serie();
        let ahora = milisegundos();
        let mods = self.asiento.modificadores();
        let cambiaron = mods != self.asiento.avisados;
        self.asiento.avisados = mods;
        for (t, _) in c.los_que(|q| matches!(q, Que::Teclado)) {
            c.enviar(Mensaje::nuevo(t, 3).u32(serie).u32(ahora).u32(codigo).u32(u32::from(apretada)));
            if cambiaron {
                c.enviar(Mensaje::nuevo(t, 4).u32(serie).u32(mods.0).u32(0).u32(mods.1).u32(0));
            }
        }
    }

    fn pulsar(&mut self, c: &mut Cliente, codigo: u32, apretada: bool) {
        let estaba = self.asiento.apretadas.contains(&codigo);
        // Las repeticiones las hace el cliente con `repeat_info`.
        if apretada == estaba {
            return;
        }
        if apretada {
            if self.asiento.apretadas.len() >= 32 {
                return;
            }
            self.asiento.apretadas.push(codigo);
            match codigo {
                BLOQ_MAYUS => self.asiento.bloqueos ^= 2,
                BLOQ_NUM => self.asiento.bloqueos ^= 16,
                _ => {}
            }
        } else {
            self.asiento.apretadas.retain(|t| *t != codigo);
        }
        self.enviar_tecla(c, codigo, apretada);
    }

    pub fn tecla(&mut self, c: &mut Cliente, s: u32, t: Tecla) {
        if self.asiento.teclado.is_none_or(|x| x.0 != c.id) {
            let destino = self.destino_del_teclado(c, s);
            self.mover_teclado(c, Some(destino));
        }
        // Texto sin tecla: lo de un método de entrada o compuesto por el sistema.
        if t.codigo == 0 {
            if t.presionada
                && let Some(letra) = t.caracter
            {
                self.escribir_letra(c, letra);
            }
            return;
        }
        let Some(codigo) = evdev(t.codigo) else { return };
        // Un modificador que se soltó o apretó sin que llegara su aviso.
        if !(0xe0..=0xe7).contains(&t.codigo) {
            for (puesto, teclas) in [(t.mayus, [42, 54]), (t.ctrl, [29, 97]), (t.superior, [125, 126])] {
                let hay = teclas.iter().any(|k| self.asiento.apretadas.contains(k));
                if puesto && !hay {
                    self.pulsar(c, teclas[0], true);
                } else if !puesto && hay {
                    for k in teclas {
                        self.pulsar(c, k, false);
                    }
                }
            }
            if !t.alt {
                self.pulsar(c, 56, false);
            }
        }
        self.pulsar(c, codigo, t.presionada);
    }

    /// Lo compuesto a medias, a los campos de texto abiertos: se ve en su sitio.
    pub fn preedicion(&mut self, c: &mut Cliente, texto: &str) {
        let campos: Vec<(u32, u32)> = c
            .objetos
            .iter()
            .filter_map(|(id, o)| match o.1 {
                Que::Texto(x) if x.activo => Some((*id, x.serie)),
                _ => None,
            })
            .collect();
        // Cursor al final, en bytes. Un `done` sin `preedit_string` la borra.
        let fin = i32::try_from(texto.len()).unwrap_or(i32::MAX);
        for (id, serie) in campos {
            if !texto.is_empty() {
                c.enviar(Mensaje::nuevo(id, 2).texto(texto).i32(fin).i32(fin));
            }
            c.enviar(Mensaje::nuevo(id, 5).u32(serie));
        }
    }

    /// A quien tiene un campo de texto abierto se le entrega por `text-input`;
    /// a los demás (X11 incluido), por una tecla libre del mapa que la escriba.
    fn escribir_letra(&mut self, c: &mut Cliente, letra: char) {
        let campos: Vec<(u32, u32)> = c
            .objetos
            .iter()
            .filter_map(|(id, o)| match o.1 {
                Que::Texto(x) if x.activo => Some((*id, x.serie)),
                _ => None,
            })
            .collect();
        if !campos.is_empty() {
            let mut b = [0; 4];
            let texto = letra.encode_utf8(&mut b);
            for (id, serie) in campos {
                c.enviar(Mensaje::nuevo(id, 3).texto(texto));
                c.enviar(Mensaje::nuevo(id, 5).u32(serie));
            }
            return;
        }
        let i = match self.asiento.extras.iter().position(|x| *x == letra) {
            Some(i) => i,
            None => {
                let i = self.asiento.siguiente_extra % teclado::xkb::EXTRAS;
                match self.asiento.extras.get_mut(i) {
                    Some(x) => *x = letra,
                    None => self.asiento.extras.push(letra),
                }
                self.asiento.siguiente_extra = i + 1;
                self.asiento.rehacer = true;
                self.releer_teclado(c);
                // El mapa nuevo empieza sin modificadores.
                let serie = self.serie();
                let (bits, bloqueos) = self.asiento.modificadores();
                for (t, _) in c.los_que(|q| matches!(q, Que::Teclado)) {
                    c.enviar(Mensaje::nuevo(t, 4).u32(serie).u32(bits).u32(0).u32(bloqueos).u32(0));
                }
                i
            }
        };
        let codigo = teclado::xkb::PRIMERA_EXTRA + i as u32;
        self.enviar_tecla(c, codigo, true);
        self.enviar_tecla(c, codigo, false);
    }

    fn punteros(c: &Cliente) -> Vec<(u32, u32)> {
        c.los_que(|q| matches!(q, Que::Puntero))
    }

    fn marco_de_puntero(c: &mut Cliente) {
        for (p, v) in Servidor::punteros(c) {
            if v >= 5 {
                c.enviar(Mensaje::nuevo(p, 5));
            }
        }
    }

    fn salir_del_puntero(&mut self, c: &mut Cliente) {
        let Some((cliente, s)) = self.asiento.puntero else { return };
        if cliente != c.id {
            return;
        }
        let serie = self.serie();
        for (p, _) in Servidor::punteros(c) {
            c.enviar(Mensaje::nuevo(p, 1).u32(serie).u32(s));
        }
        Servidor::marco_de_puntero(c);
        self.asiento.puntero = None;
    }

    /// Quita el puntero a quien lo tenga, sea o no este cliente.
    fn soltar_puntero(&mut self, c: &mut Cliente) {
        match self.asiento.puntero {
            Some((otro, _)) if otro != c.id => {
                self.con_cliente(otro, |s, d| s.salir_del_puntero(d));
            }
            _ => self.salir_del_puntero(c),
        }
    }

    /// Lleva el puntero a la superficie que toca de la ventana `s`.
    fn apuntar(&mut self, c: &mut Cliente, s: u32, x: i32, y: i32) {
        let g = super::ventanas::geometria(c, s);
        let (rx, ry) = (x.saturating_add(g.x), y.saturating_add(g.y));
        // Con un botón apretado sigue en la misma aunque salga de ella.
        let agarrada = self
            .asiento
            .puntero
            .filter(|p| p.0 == c.id && self.asiento.botones != 0 && superficie::raiz_de(&c.superficies, p.1).0 == s);
        let destino = match agarrada {
            Some((_, q)) => {
                let (_, qx, qy) = superficie::raiz_de(&c.superficies, q);
                Some((q, rx.saturating_sub(qx), ry.saturating_sub(qy)))
            }
            None => bajo(c, s, rx, ry),
        };
        let Some((q, lx, ly)) = destino else {
            self.soltar_puntero(c);
            return;
        };
        if self.asiento.puntero != Some((c.id, q)) {
            self.soltar_puntero(c);
            self.asiento.puntero = Some((c.id, q));
            self.asiento.posicion = (lx, ly);
            let serie = self.serie();
            for (p, _) in Servidor::punteros(c) {
                c.enviar(Mensaje::nuevo(p, 0).u32(serie).u32(q).fijo(lx).fijo(ly));
            }
            Servidor::marco_de_puntero(c);
        } else if self.asiento.posicion != (lx, ly) {
            self.asiento.posicion = (lx, ly);
            let ahora = milisegundos();
            for (p, _) in Servidor::punteros(c) {
                c.enviar(Mensaje::nuevo(p, 2).u32(ahora).fijo(lx).fijo(ly));
            }
            Servidor::marco_de_puntero(c);
        }
    }

    pub fn raton(&mut self, c: &mut Cliente, s: u32, (x, y): (i32, i32), botones: u32, cambiados: u32) {
        if self.arrastrando(c.id) {
            self.asiento.botones = botones;
            self.arrastrar(c, s, x, y, botones == 0);
            return;
        }
        // El punto se mira con los botones de antes: al apretar el primero
        // todavía no hay ninguna superficie agarrada.
        self.apuntar(c, s, x, y);
        let ahora = milisegundos();
        // IZQUIERDO, DERECHO y MEDIO del escritorio → `BTN_*`.
        for (bit, codigo) in [(1, 0x110), (2, 0x111), (4, 0x112)] {
            if cambiados & bit == 0 {
                continue;
            }
            let serie = self.serie();
            for (p, _) in Servidor::punteros(c) {
                c.enviar(Mensaje::nuevo(p, 3).u32(serie).u32(ahora).u32(codigo).u32(u32::from(botones & bit != 0)));
            }
            Servidor::marco_de_puntero(c);
        }
        self.asiento.botones = botones;
    }

    pub fn rueda(&mut self, c: &mut Cliente, s: u32, (x, y): (i32, i32), pasos: i32) {
        self.apuntar(c, s, x, y);
        let ahora = milisegundos();
        let pasos = pasos.clamp(-64, 64);
        for (p, v) in Servidor::punteros(c) {
            if v >= 5 {
                c.enviar(Mensaje::nuevo(p, 6).u32(0));
            }
            // Hacia arriba es negativo; 15 unidades por muesca de 3 renglones.
            if v >= 8 {
                c.enviar(Mensaje::nuevo(p, 9).u32(0).i32(-pasos * 40));
            } else if v >= 5 {
                c.enviar(Mensaje::nuevo(p, 8).u32(0).i32(-pasos.signum()));
            }
            c.enviar(Mensaje::nuevo(p, 4).u32(ahora).u32(0).fijo(-pasos * 5));
        }
        Servidor::marco_de_puntero(c);
    }

    pub fn fuera(&mut self, c: &mut Cliente, s: u32) {
        if self.asiento.puntero.is_some_and(|p| p.0 == c.id && superficie::raiz_de(&c.superficies, p.1).0 == s) {
            self.asiento.botones = 0;
            self.salir_del_puntero(c);
        }
    }

    pub fn movimiento(&mut self, c: &mut Cliente, dx: i32, dy: i32) {
        let us = (Instante::ahora().como_ns() / 1000) as u64;
        for (r, _) in c.los_que(|q| matches!(q, Que::Relativo)) {
            c.enviar(Mensaje::nuevo(r, 0).u32((us >> 32) as u32).u32(us as u32).fijo(dx).fijo(dy).fijo(dx).fijo(dy));
        }
        Servidor::marco_de_puntero(c);
    }

    // --- La imagen del puntero ------------------------------------------------------

    /// La ventana del escritorio donde está el puntero de este cliente.
    fn ventana_del_puntero(&self, c: &Cliente) -> Option<usize> {
        let (_, s) = self.asiento.puntero.filter(|p| p.0 == c.id)?;
        self.ventana_de(c.id, superficie::raiz_de(&c.superficies, s).0)
    }

    fn poner_forma(&mut self, c: &Cliente, forma: u32) {
        let Some(i) = self.ventana_del_puntero(c) else { return };
        if let Err(f) = self.escritorio.cursor(self.ventanas[i].v.id, forma) {
            eprintln!("linux: wayland: no se pudo cambiar el puntero: {}", f);
        }
    }

    pub fn de_puntero(&mut self, c: &mut Cliente, id: u32, op: u16, a: &mut Args<'_>) -> Result<(), Fallo> {
        match op {
            0 => {
                let (_serie, s) = (a.u32()?, a.u32()?);
                let punta = (a.medida()?, a.medida()?);
                // Solo lo cambia quien lo tiene encima.
                if self.asiento.puntero.is_none_or(|p| p.0 != c.id) {
                    return Ok(());
                }
                if s == 0 {
                    self.asiento.imagen = Some((c.id, None));
                    self.poner_forma(c, cursor::OCULTO);
                    return Ok(());
                }
                let Some(sup) = c.superficies.get_mut(&s) else {
                    return Err(Fallo { objeto: id, codigo: error::OBJETO, texto: "la superficie no existe" });
                };
                if !matches!(sup.papel, Papel::Ninguno | Papel::Cursor { .. }) || sup.xdg.is_some() {
                    return Err(Fallo { objeto: id, codigo: 0, texto: "la superficie ya tiene otro papel" });
                }
                sup.papel = Papel::Cursor { punta };
                self.asiento.imagen = Some((c.id, Some(s)));
                self.confirmar_cursor(c, s);
            }
            1 => c.borrar(id),
            _ => return Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
        Ok(())
    }

    /// Manda al escritorio la imagen de la superficie que hace de puntero.
    pub fn confirmar_cursor(&mut self, c: &mut Cliente, s: u32) {
        if self.asiento.imagen != Some((c.id, Some(s))) {
            return;
        }
        let Some(i) = self.ventana_del_puntero(c) else { return };
        let Some(sup) = c.superficies.get(&s) else { return };
        let Papel::Cursor { punta } = sup.papel else { return };
        let (ancho, alto) = sup.medidas();
        let (ancho, alto) = (ancho.min(64), alto.min(64));
        if ancho <= 0 || alto <= 0 {
            return;
        }
        let mut lienzo = alloc::vec![0u32; (ancho * alto) as usize];
        sup.pintar(&mut lienzo, ancho as usize, Caja::nueva(0, 0, ancho, alto), 0, 0, false);
        let bytes: Vec<u8> = lienzo.iter().flat_map(|p| superficie::sin_premultiplicar(*p).to_le_bytes()).collect();
        let memoria = Memoria::crear(bytes.len() as u64).and_then(|m| m.escribir(0, &bytes).map(|()| m));
        let id = self.ventanas[i].v.id;
        match memoria {
            Ok(m) => {
                if let Err(f) = self.escritorio.cursor_imagen(id, punta, ancho as u32, alto as u32, &m) {
                    eprintln!("linux: wayland: no se pudo poner el puntero: {}", f);
                }
            }
            Err(e) => eprintln!("linux: wayland: no hay memoria para el puntero: {}", e.nombre()),
        }
    }

    /// `wp_cursor_shape_device_v1.set_shape`.
    pub fn forma_de_cursor(&mut self, c: &mut Cliente, forma: u32) {
        let forma = match forma {
            4 | 16 => cursor::MANO,
            5 | 6 => cursor::ESPERA,
            8 => cursor::CRUZ,
            9 | 10 => cursor::TEXTO,
            13 | 17 | 32 => cursor::MOVER,
            14 | 15 => cursor::PROHIBIDO,
            18 | 25 | 26 | 30 => cursor::HORIZONTAL,
            19 | 22 | 27 | 31 => cursor::VERTICAL,
            20 | 24 | 28 => cursor::DIAGONAL_CONTRARIA,
            21 | 23 | 29 => cursor::DIAGONAL_PRINCIPAL,
            _ => cursor::FLECHA,
        };
        self.asiento.imagen = None;
        self.poner_forma(c, forma);
    }

    // --- Captura del ratón ----------------------------------------------------------

    /// Pide al escritorio la captura que toca a la ventana de la raíz `s`.
    pub fn pedir_captura(&mut self, c: &Cliente, s: u32) {
        let Some(i) = self.ventana_de(c.id, s) else { return };
        let restriccion = c.objetos.values().find_map(|o| match o.1 {
            Que::Restriccion(r) if !r.gastada && superficie::raiz_de(&c.superficies, r.superficie).0 == s => Some(r.fijar),
            _ => None,
        });
        let mut modo = match restriccion {
            Some(true) => captura::FIJAR,
            Some(false) => captura::CONFINAR,
            None => captura::NINGUNA,
        };
        if c.objetos.values().any(|o| matches!(o.1, Que::Relativo)) {
            modo |= captura::RELATIVO;
        }
        if let Err(f) = self.escritorio.capturar(self.ventanas[i].v.id, modo) {
            eprintln!("linux: wayland: no se pudo capturar el ratón: {}", f);
        }
    }

    pub fn pedir_relativo(&mut self, c: &Cliente) {
        let raices: Vec<u32> = self.ventanas.iter().filter(|v| v.cliente == c.id && !v.popup).map(|v| v.superficie).collect();
        raices.into_iter().for_each(|s| self.pedir_captura(c, s));
    }

    pub fn nueva_restriccion(&mut self, c: &mut Cliente, nuevo: u32, version: u32, s: u32, fijar: bool, una_vez: bool) -> Result<(), Fallo> {
        c.nuevo(nuevo, version, Que::Restriccion(Restriccion { superficie: s, fijar, una_vez, gastada: false }))?;
        let raiz = superficie::raiz_de(&c.superficies, s).0;
        self.pedir_captura(c, raiz);
        Ok(())
    }

    pub fn de_restriccion(&mut self, c: &mut Cliente, id: u32, op: u16, _a: &mut Args<'_>) -> Result<(), Fallo> {
        let Some((_, Que::Restriccion(r))) = c.objetos.get(&id) else { return Ok(()) };
        let (s, fijar) = (r.superficie, r.fijar);
        match op {
            0 => {
                c.borrar(id);
                let raiz = superficie::raiz_de(&c.superficies, s).0;
                self.pedir_captura(c, raiz);
            }
            // La pista de posición y la región: el escritorio confina al
            // contenido de la ventana y devuelve el puntero donde estaba.
            1 | 2 if fijar => {}
            1 => {}
            _ => return Err(Fallo { objeto: id, codigo: error::METODO, texto: "el objeto no tiene esa operación" }),
        }
        Ok(())
    }

    /// El escritorio activó o soltó la captura de la ventana `s`.
    pub fn captura(&mut self, c: &mut Cliente, s: u32, si: bool) {
        let suyas: Vec<u32> = c
            .objetos
            .iter()
            .filter(|o| matches!(o.1.1, Que::Restriccion(r) if !r.gastada && superficie::raiz_de(&c.superficies, r.superficie).0 == s))
            .map(|o| *o.0)
            .collect();
        for id in suyas {
            // `locked`/`confined` = 0; `unlocked`/`unconfined` = 1.
            c.enviar(Mensaje::nuevo(id, u16::from(!si)));
            if !si && let Some((_, Que::Restriccion(r))) = c.objetos.get_mut(&id) {
                r.gastada = r.una_vez;
            }
        }
    }

    // --- Lo que desaparece ------------------------------------------------------------

    pub fn olvidar_superficie(&mut self, cliente: u64, s: u32) {
        let era = Some((cliente, s));
        if self.asiento.teclado == era {
            self.asiento.teclado = None;
        }
        if self.asiento.puntero == era {
            self.asiento.puntero = None;
            self.asiento.botones = 0;
        }
        if self.asiento.imagen == Some((cliente, Some(s))) {
            self.asiento.imagen = None;
        }
        self.olvidar_icono(cliente, s);
    }

    pub fn olvidar_en_asiento(&mut self, cliente: u64) {
        if self.asiento.teclado.is_some_and(|t| t.0 == cliente) {
            self.asiento.teclado = None;
        }
        if self.asiento.puntero.is_some_and(|t| t.0 == cliente) {
            self.asiento.puntero = None;
            self.asiento.botones = 0;
        }
        if self.asiento.imagen.is_some_and(|t| t.0 == cliente) {
            self.asiento.imagen = None;
        }
    }
}
