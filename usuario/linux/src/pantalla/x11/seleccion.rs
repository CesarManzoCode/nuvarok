//! El portapapeles y la selección primaria entre X y los demás (ICCCM 2). Si
//! la tiene un programa de X, el gestor pide lo que haga falta a su dueño; si
//! la tiene otro, el gestor es el dueño en X y lo sirve. Lo grande va por
//! trozos (`INCR`).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::super::datos::{PedidoX, TEXTOS};
use super::super::servidor::Servidor;
use super::super::tubos::{Escritura, Recibido};
use super::cable::{Peticion, Suceso, Vista, mascara, pide, predefinido, suceso};
use super::gestor::{Espera, Gestor};
use crate::archivo::{Abierto, o};

/// Traspasos a la vez en cada sentido.
const MAXIMO_TRASPASOS: usize = 32;
const MAXIMO_RECIBIDO: usize = 4 << 20;
/// Lo que va en una sola propiedad; más, por trozos.
const TROZO: usize = 64 * 1024;
/// Palabras de 32 bits de una propiedad que llega.
const LARGO_TRASPASO: u32 = (MAXIMO_RECIBIDO / 4) as u32;

/// Para quién es lo que llega de un dueño de X.
enum Para {
    /// La lista de tipos (`TARGETS`): cuál selección y en qué turno.
    Tipos(usize, u32),
    /// El texto del portapapeles de Nuvarok.
    Nuvarok,
    Cliente(u64, Arc<Abierto>),
}

struct Llegada {
    para: Para,
    datos: Vec<u8>,
    por_trozos: bool,
}

/// Lo que se le está dando a un programa de X.
struct Salida {
    pedidor: u32,
    propiedad: u32,
    seleccion: u32,
    destino: u32,
    hora: u32,
    /// Lo que todavía está escribiendo el dueño de Wayland.
    llegando: Option<Arc<Recibido>>,
    datos: Arc<Vec<u8>>,
    hecho: usize,
    por_trozos: bool,
    latino: bool,
}

#[derive(Default)]
struct Una {
    /// El último cambio de la selección que se miró.
    visto: Option<u32>,
    /// El gestor es el dueño en X.
    mia: bool,
    /// Cambia con cada dueño: lo que llegue de uno anterior no vale.
    turno: u32,
    /// Tipo y átomo de lo que ofrece el dueño de X.
    de_x: Vec<(String, u32)>,
    /// Tipo y átomo de lo que ofrece el gestor.
    ofrecido: Vec<(String, u32)>,
}

#[derive(Default)]
pub struct Selecciones {
    /// El portapapeles y la primaria.
    dos: [Una; 2],
    llegadas: BTreeMap<u32, Llegada>,
    salidas: Vec<Salida>,
}

/// UTF-8 a ISO 8859-1, que es lo que dice `STRING`.
fn a_latino(texto: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(texto).chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect()
}

fn de_latino(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(|b| char::from(*b)).collect::<String>().into_bytes()
}

impl Gestor {
    fn atomo_de(&self, i: usize) -> u32 {
        // `PRIMARY` es el átomo 1.
        if i == 0 { self.atomos.clipboard } else { 1 }
    }

    fn cual(&self, atomo: u32) -> Option<usize> {
        (0..2).find(|i| self.atomo_de(*i) == atomo)
    }

    /// El átomo del mejor texto de una lista.
    fn texto_en(&self, de_x: &[(String, u32)]) -> Option<u32> {
        [self.atomos.utf8, predefinido::CADENA, self.atomos.text]
            .into_iter()
            .find(|a| de_x.iter().any(|x| x.1 == *a))
            .or_else(|| TEXTOS.iter().find_map(|t| de_x.iter().find(|x| x.0 == *t).map(|x| x.1)))
    }

    /// `XFixesSelectionNotify`.
    pub fn cambio_de_dueno(&mut self, s: &mut Servidor, dueno: u32, seleccion: u32) {
        let Some(i) = self.cual(seleccion) else { return };
        if dueno == self.propia {
            return;
        }
        let u = &mut self.selecciones.dos[i];
        u.mia = false;
        u.turno = u.turno.wrapping_add(1);
        u.de_x.clear();
        let turno = u.turno;
        if dueno == 0 {
            s.seleccion_de_x(i == 1, Vec::new());
            return;
        }
        let destino = self.atomos.targets;
        self.convertir(seleccion, destino, Para::Tipos(i, turno));
    }

    /// Pide al dueño de X que deje `destino` en una ventana nueva.
    fn convertir(&mut self, seleccion: u32, destino: u32, para: Para) {
        if self.selecciones.llegadas.len() >= MAXIMO_TRASPASOS {
            // El que lleva más: su dueño no contesta.
            if let Some(w) = self.selecciones.llegadas.keys().next().copied() {
                self.abandonar_traspaso(w);
            }
        }
        let w = self.cable.crear_ventana(mascara::PROPIEDAD);
        self.selecciones.llegadas.insert(w, Llegada { para, datos: Vec::new(), por_trozos: false });
        let p = Peticion::nueva(pide::CONVERTIR, 0).u32(w).u32(seleccion).u32(destino).u32(self.atomos.traspaso).u32(0);
        self.cable.hacer(p);
    }

    /// Soltar la llegada cierra la tubería de quien la esperaba.
    pub fn abandonar_traspaso(&mut self, w: u32) {
        if self.selecciones.llegadas.remove(&w).is_some() {
            self.cable.destruir_ventana(w);
        }
    }

    /// `SelectionNotify`: el dueño contestó.
    pub fn llego_seleccion(&mut self, v: Vista<'_>) {
        let (w, propiedad) = (v.u32(8), v.u32(20));
        if !self.selecciones.llegadas.contains_key(&w) {
            return;
        }
        if propiedad == 0 {
            self.abandonar_traspaso(w);
            return;
        }
        let traspaso = self.atomos.traspaso;
        self.cable.leer_propiedad(w, traspaso, LARGO_TRASPASO, true, Espera::Traspaso(w));
    }

    /// Un `PropertyNotify` de un traspaso en cualquiera de los dos sentidos.
    pub fn de_traspaso(&mut self, w: u32, nombre: u32, borrada: bool) -> bool {
        let traspaso = self.atomos.traspaso;
        if let Some(l) = self.selecciones.llegadas.get(&w) {
            if nombre == traspaso && !borrada && l.por_trozos {
                self.cable.leer_propiedad(w, traspaso, LARGO_TRASPASO, true, Espera::Traspaso(w));
            }
            return true;
        }
        if borrada
            && let Some(i) = self.selecciones.salidas.iter().position(|x| x.pedidor == w && x.propiedad == nombre && x.por_trozos)
        {
            self.siguiente_trozo(i);
            return true;
        }
        false
    }

    pub fn llego_propiedad(&mut self, s: &mut Servidor, w: u32, v: Vista<'_>) {
        let (formato, tipo, sobra) = (v.u8(1), v.u32(8), v.u32(12));
        let largo = (v.u32(16) as usize).saturating_mul(usize::from(formato / 8));
        let datos = v.trozo(32, largo);
        let incr = self.atomos.incr;
        let Some(l) = self.selecciones.llegadas.get_mut(&w) else { return };
        if tipo == incr && !l.por_trozos {
            // Al borrarla (ya se hizo) el dueño empieza a mandar.
            l.por_trozos = true;
            return;
        }
        if sobra != 0 || l.datos.len().saturating_add(datos.len()) > MAXIMO_RECIBIDO || l.datos.try_reserve(datos.len()).is_err() {
            self.abandonar_traspaso(w);
            return;
        }
        if tipo == predefinido::CADENA {
            l.datos.extend_from_slice(&de_latino(datos));
        } else {
            l.datos.extend_from_slice(datos);
        }
        if l.por_trozos && !datos.is_empty() {
            return;
        }
        let Some(l) = self.selecciones.llegadas.remove(&w) else { return };
        self.cable.destruir_ventana(w);
        match l.para {
            Para::Tipos(i, turno) => self.lista_de_tipos(s, i, turno, &l.datos),
            Para::Nuvarok => s.copiar_de_x(l.datos),
            Para::Cliente(cliente, destino) => s.enviar_datos(cliente, Arc::new(l.datos), destino),
        }
    }

    fn lista_de_tipos(&mut self, s: &mut Servidor, i: usize, turno: u32, datos: &[u8]) {
        if self.selecciones.dos[i].turno != turno {
            return;
        }
        let atomos: Vec<u32> = datos.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).take(128).collect();
        if atomos.is_empty() {
            self.destinos_completos(s, i, turno);
        }
        for (n, &a) in atomos.iter().enumerate() {
            let p = Peticion::nueva(pide::NOMBRE_DE_ATOMO, 0).u32(a);
            self.cable.pedir(p, Espera::Destino(i, turno, a, n + 1 == atomos.len()));
        }
    }

    pub fn anotar_destino(&mut self, i: usize, turno: u32, atomo: u32, nombre: String) {
        let u = &mut self.selecciones.dos[i];
        if u.turno == turno && u.de_x.len() < 128 {
            u.de_x.push((nombre, atomo));
        }
    }

    pub fn destinos_completos(&mut self, s: &mut Servidor, i: usize, turno: u32) {
        let u = &self.selecciones.dos[i];
        if u.turno != turno {
            return;
        }
        let texto = self.texto_en(&u.de_x);
        // Lo que tiene forma de tipo MIME, y los textos como los piden en Wayland.
        let mut tipos: Vec<String> = u.de_x.iter().map(|x| x.0.clone()).filter(|t| t.contains('/')).collect();
        if texto.is_some() {
            for t in TEXTOS {
                if !tipos.iter().any(|x| x == t) {
                    tipos.push(String::from(t));
                }
            }
        }
        s.seleccion_de_x(i == 1, tipos);
        if i == 0
            && let Some(t) = texto
        {
            let seleccion = self.atomo_de(0);
            self.convertir(seleccion, t, Para::Nuvarok);
        }
    }

    /// Lo que cambió en las selecciones y lo que espera.
    pub fn atender_selecciones(&mut self, s: &mut Servidor) {
        // Los que quieren leer lo de un programa de X.
        for PedidoX { primaria, tipo, cliente, destino } in s.pedidos_de_x() {
            let i = usize::from(primaria);
            let de_x = &self.selecciones.dos[i].de_x;
            let atomo = if TEXTOS.contains(&tipo.as_str()) {
                self.texto_en(de_x)
            } else {
                de_x.iter().find(|x| x.0 == tipo).map(|x| x.1)
            };
            // Sin él, soltar el destino le cierra la tubería.
            if let Some(a) = atomo {
                let seleccion = self.atomo_de(i);
                self.convertir(seleccion, a, Para::Cliente(cliente, destino));
            }
        }
        for i in 0..2 {
            let (cambio, de_x, tipos) = s.estado_de_seleccion(i == 1);
            if self.selecciones.dos[i].visto == Some(cambio) {
                continue;
            }
            self.selecciones.dos[i].visto = Some(cambio);
            if de_x {
                continue;
            }
            let u = &mut self.selecciones.dos[i];
            u.turno = u.turno.wrapping_add(1);
            u.de_x.clear();
            u.ofrecido.clear();
            let (turno, mia) = (u.turno, u.mia);
            if tipos.is_empty() {
                if mia {
                    self.selecciones.dos[i].mia = false;
                    let seleccion = self.atomo_de(i);
                    self.cable.hacer(Peticion::nueva(pide::PONER_DUENO, 0).u32(0).u32(seleccion).u32(0));
                }
                continue;
            }
            let propios: Vec<String> = tipos.into_iter().filter(|t| t.contains('/')).take(64).collect();
            if propios.is_empty() {
                self.selecciones.dos[i].ofrecido = TEXTOS.iter().map(|t| (String::from(*t), 0)).collect();
                self.ofrecer_en_x(i, turno);
                continue;
            }
            let n = propios.len();
            for (k, t) in propios.into_iter().enumerate() {
                let para = Espera::Ofrecido(i, turno, t.clone(), k + 1 == n);
                self.cable.atomo(&t, para);
            }
        }
        // Lo que un dueño de Wayland ya terminó de escribir.
        let mut k = 0;
        while k < self.selecciones.salidas.len() {
            let x = &mut self.selecciones.salidas[k];
            if x.llegando.as_ref().is_some_and(|r| r.cerrado.load(Ordering::SeqCst)) {
                let Some(r) = x.llegando.take() else { break };
                let datos = core::mem::take(&mut *r.datos.tomar());
                x.datos = Arc::new(if x.latino { a_latino(&datos) } else { datos });
                if self.entregar(k) {
                    continue;
                }
            }
            k += 1;
        }
    }

    pub fn anotar_ofrecido(&mut self, i: usize, turno: u32, tipo: String, atomo: u32) {
        let u = &mut self.selecciones.dos[i];
        if u.turno == turno {
            u.ofrecido.push((tipo, atomo));
        }
    }

    pub fn ofrecer_en_x(&mut self, i: usize, turno: u32) {
        if self.selecciones.dos[i].turno != turno {
            return;
        }
        self.selecciones.dos[i].mia = true;
        let seleccion = self.atomo_de(i);
        let p = Peticion::nueva(pide::PONER_DUENO, 0).u32(self.propia).u32(seleccion).u32(0);
        self.cable.hacer(p);
    }

    /// Contesta a quien pidió la selección; `propiedad` 0 = no se pudo.
    fn avisar_seleccion(&mut self, pedidor: u32, seleccion: u32, destino: u32, propiedad: u32, hora: u32) {
        let e = Suceso::nuevo(suceso::SELECCION, 0)
            .u32(4, hora)
            .u32(8, pedidor)
            .u32(12, seleccion)
            .u32(16, destino)
            .u32(20, propiedad);
        self.cable.mandar_suceso(pedidor, 0, &e);
    }

    /// `SelectionRequest`: un programa de X quiere lo que ofrece el gestor.
    pub fn pide_seleccion(&mut self, s: &mut Servidor, v: Vista<'_>) {
        let (hora, dueno, pedidor) = (v.u32(4), v.u32(8), v.u32(12));
        let (seleccion, destino, propiedad) = (v.u32(16), v.u32(20), v.u32(24));
        // Los clientes viejos no dicen propiedad.
        let propiedad = if propiedad == 0 { destino } else { propiedad };
        let a = self.atomos;
        if seleccion == a.xim_servidor && dueno == self.propia {
            let hay = self.xim_seleccion(pedidor, destino, propiedad);
            self.avisar_seleccion(pedidor, seleccion, destino, if hay { propiedad } else { 0 }, hora);
            return;
        }
        let i = self.cual(seleccion).filter(|i| dueno == self.propia && self.selecciones.dos[*i].mia);
        let Some(i) = i else {
            self.avisar_seleccion(pedidor, seleccion, destino, 0, hora);
            return;
        };
        let textos = [a.utf8, predefinido::CADENA, a.text];
        let (_, _, tipos) = s.estado_de_seleccion(i == 1);
        let hay_texto = tipos.iter().any(|t| TEXTOS.contains(&t.as_str()));
        if destino == a.targets {
            let mut v = alloc::vec![a.targets, a.timestamp];
            if hay_texto {
                v.extend_from_slice(&textos);
            }
            v.extend(self.selecciones.dos[i].ofrecido.iter().map(|x| x.1).filter(|a| *a != 0));
            self.cable.propiedad32(pedidor, propiedad, predefinido::ATOMO, &v);
            self.avisar_seleccion(pedidor, seleccion, destino, propiedad, hora);
            return;
        }
        if destino == a.timestamp {
            self.cable.propiedad32(pedidor, propiedad, predefinido::ENTERO, &[hora]);
            self.avisar_seleccion(pedidor, seleccion, destino, propiedad, hora);
            return;
        }
        let tipo = if textos.contains(&destino) {
            // El texto en el mejor tipo que tenga el dueño.
            TEXTOS.iter().find(|t| tipos.iter().any(|x| x == *t)).map(|t| String::from(*t))
        } else {
            let ofrecido = &self.selecciones.dos[i].ofrecido;
            ofrecido.iter().find(|x| x.1 == destino && destino != 0).map(|x| x.0.clone())
        };
        let Some(tipo) = tipo else {
            self.avisar_seleccion(pedidor, seleccion, destino, 0, hora);
            return;
        };
        if self.selecciones.salidas.len() >= MAXIMO_TRASPASOS {
            let viejo = self.selecciones.salidas.remove(0);
            if viejo.llegando.is_some() {
                self.avisar_seleccion(viejo.pedidor, viejo.seleccion, viejo.destino, 0, viejo.hora);
            }
        }
        let recibido = Recibido::nuevo(s.timbre.clone());
        let tuberia = Abierto::nuevo(Arc::new(Escritura(recibido.clone())), o::SOLO_ESCRIBIR, None);
        let de_nuvarok = s.pedir_a_fuente(i == 1, &tipo, tuberia);
        let mut salida = Salida {
            pedidor,
            propiedad,
            seleccion,
            destino,
            hora,
            llegando: Some(recibido),
            datos: Arc::new(Vec::new()),
            hecho: 0,
            por_trozos: false,
            latino: destino == predefinido::CADENA,
        };
        // El texto de Nuvarok ya está; lo de un cliente llega por la tubería.
        if let Some(t) = de_nuvarok {
            salida.llegando = None;
            salida.datos = if salida.latino { Arc::new(a_latino(&t)) } else { t };
            self.selecciones.salidas.push(salida);
            self.entregar(self.selecciones.salidas.len() - 1);
        } else {
            self.selecciones.salidas.push(salida);
        }
    }

    /// `TEXT` se contesta como `UTF8_STRING`.
    fn tipo_de(&self, destino: u32) -> u32 {
        if destino == self.atomos.text { self.atomos.utf8 } else { destino }
    }

    /// Ya están los datos de la salida `k`; `true` si quedó terminada (y quitada).
    fn entregar(&mut self, k: usize) -> bool {
        let Some(x) = self.selecciones.salidas.get_mut(k) else { return false };
        let (pedidor, seleccion, destino, propiedad, hora) = (x.pedidor, x.seleccion, x.destino, x.propiedad, x.hora);
        let datos = x.datos.clone();
        if datos.len() > TROZO {
            x.por_trozos = true;
            // Se avisa cuando borra la propiedad.
            self.cable.atributos(pedidor, mascara::PROPIEDAD | mascara::FOCO);
            let incr = self.atomos.incr;
            self.cable.propiedad32(pedidor, propiedad, incr, &[datos.len() as u32]);
            self.avisar_seleccion(pedidor, seleccion, destino, propiedad, hora);
            return false;
        }
        let tipo = self.tipo_de(destino);
        self.cable.propiedad8(pedidor, propiedad, tipo, &datos);
        self.avisar_seleccion(pedidor, seleccion, destino, propiedad, hora);
        self.selecciones.salidas.remove(k);
        true
    }

    fn siguiente_trozo(&mut self, k: usize) {
        let Some(x) = self.selecciones.salidas.get_mut(k) else { return };
        let (pedidor, propiedad, destino) = (x.pedidor, x.propiedad, x.destino);
        let datos = x.datos.clone();
        let desde = x.hecho.min(datos.len());
        let trozo = &datos[desde..datos.len().min(desde + TROZO)];
        x.hecho = desde + trozo.len();
        // Uno vacío dice que se acabó.
        let fin = trozo.is_empty();
        let tipo = self.tipo_de(destino);
        self.cable.propiedad8(pedidor, propiedad, tipo, trozo);
        if fin {
            self.selecciones.salidas.remove(k);
        }
    }

    pub fn olvidar_pedidor(&mut self, w: u32) {
        self.selecciones.salidas.retain(|x| x.pedidor != w);
    }
}
