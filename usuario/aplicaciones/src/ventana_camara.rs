//! La ventana «Cámara y TV»: ver una cámara y tomar fotos, ver televisión
//! hasta donde alguna gráfica la decodifique y decidir qué programa usa qué.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use camara::cliente::{Cliente, Flujo, Rechazo, Suceso as Aviso, Sucesos};
use camara::permisos::{Clase, Decision, quien_pregunta};
use camara::ts::Programa;
use controlador::familias::camara::{Formato, InfoCamara, InfoFrontal, Pedido, Sistema};
use dibujo::Rect;
use entorno::ancla::proteccion;
use entorno::sesion::{self, Sesion};
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{Escritorio, Suceso};
use nv::interfaz::{modo_espera, senales};
use nv::tiempo::{Duracion, Instante, monotonico};
use nv::{Error, Puerto};
use video::cliente::Cliente as Video;

use crate::base::{App, Escena, Imagen};
use crate::controles::{
    Campo, Dialogo, IZQUIERDO, Lista, Raton, alto_boton, ancho_desplazamiento, barra_estado, boton, botonera, botonera_en, parte,
    repartir, todo,
};
use crate::dedo::{self, Dedo, Mirada};
use crate::tv::Reproductor;
use crate::tv_sonido::{self, Sonido};

const SISTEMAS: [(Sistema, &str); 8] = [
    (Sistema::DvbT, "DVB-T"),
    (Sistema::DvbT2, "DVB-T2"),
    (Sistema::DvbC, "cable DVB-C"),
    (Sistema::ClearQam, "cable QAM"),
    (Sistema::Atsc, "ATSC"),
    (Sistema::IsdbT, "ISDB-T"),
    (Sistema::DvbS, "satélite DVB-S"),
    (Sistema::DvbS2, "satélite DVB-S2"),
];

#[derive(Clone, Copy, PartialEq)]
enum Vista {
    Camara,
    Tv,
    Permisos,
}

#[derive(Clone, Copy)]
enum Boton {
    Vista(Vista),
    Camara,
    Modo,
    Ver,
    Foto,
    Sintonizador,
    Sistema,
    Polarizacion,
    Sintonizar,
    Programas,
    Parar,
    Permisos,
    Decidir(Option<Decision>),
}

const PARTES: [&str; 3] = ["botones", "estado", "contenido"];
const ATAJOS: [(&str, &str); 1] = [("espacio", "foto")];
const CADA: u64 = 2000;

/// Lo que la configuración decide de esta ventana.
#[derive(Default)]
struct Opciones {
    /// Qué botones van y en qué orden; sin escribir, todos.
    botones: Option<Vec<String>>,
    partes: Vec<&'static str>,
}

impl Opciones {
    fn de(app: &App) -> Opciones {
        Opciones {
            botones: app.opcion("botones").map(|v| v.split(',').map(|b| String::from(b.trim())).collect()),
            partes: app.partes(&PARTES),
        }
    }
}

/// Lo que hay que repetir si el dueño permite.
#[derive(Clone, Copy)]
enum Reintento {
    Ver,
    Foto,
    Sintonizar,
    Programas,
    VerPrograma(usize),
}

/// Para qué se abrió el diálogo del super sudo.
enum Para {
    Leer,
    Fijar(String, Clase, Option<Decision>),
    /// El servicio contestó que falta que el dueño decida por ese programa.
    Pregunta(String, Clase, Reintento),
}

/// Lo que se ve de una regla o de un pedido en la vista de permisos.
struct Permiso {
    programa: String,
    clase: Clase,
    decision: Option<Decision>,
}

struct Ventana<'a> {
    s: &'a Sesion,
    c: Cliente,
    vista: Vista,
    imagen: Option<Imagen>,
    serie: u64,
    estado: String,
    camaras: Vec<(u32, InfoCamara)>,
    camara: usize,
    /// Tamaños de la cámara elegida, del mayor al menor.
    modos: Vec<(u32, u32)>,
    modo: usize,
    flujo: Option<Flujo>,
    foto: Option<Sucesos>,
    frontales: Vec<(u32, InfoFrontal)>,
    frontal: usize,
    sistema: usize,
    vertical: bool,
    frecuencia: Campo,
    escribiendo: bool,
    programas: Vec<Programa>,
    ts: Option<(u32, Sucesos)>,
    tv: Option<Reproductor>,
    sonido: Option<Sonido>,
    permisos: Vec<Permiso>,
    dialogo: Option<(Dialogo, Para)>,
    /// La lectura de huella que acompaña al diálogo.
    dedo: Option<Dedo>,
    lista: Lista,
    /// Cambió lo que hay que vigilar.
    fuentes: bool,
    opciones: Opciones,
}

fn mal(r: Rechazo) -> String {
    r.texto
}

/// Megahercios con decimales en hercios.
fn hercios(t: &str) -> Option<u64> {
    let (entera, decimal) = t.trim().split_once(['.', ',']).unwrap_or((t.trim(), ""));
    if decimal.len() > 6 || !decimal.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut fraccion = 0;
    for i in 0..6 {
        fraccion = fraccion * 10 + u64::from(decimal.as_bytes().get(i).map_or(0, |b| b - b'0'));
    }
    entera.parse::<u64>().ok()?.checked_mul(1_000_000)?.checked_add(fraccion)
}

impl<'a> Ventana<'a> {
    /// Vuelve a preguntar qué hay. Los fallos quedan a la vista.
    fn medir(&mut self) {
        match self.c.camaras() {
            Ok(c) => {
                if c.len() != self.camaras.len() || c.iter().zip(&self.camaras).any(|(a, b)| a.0 != b.0) {
                    self.camaras = c;
                    self.camara = 0;
                    self.parar_camara();
                    self.elegir_camara();
                }
            }
            Err(r) => self.estado = format!("Cámaras: {}", r.texto),
        }
        match self.c.frontales() {
            Ok(f) => {
                if f.len() != self.frontales.len() {
                    self.frontales = f;
                    self.frontal = 0;
                }
            }
            Err(r) => self.estado = format!("Sintonizadores: {}", r.texto),
        }
    }

    fn elegir_camara(&mut self) {
        self.modos.clear();
        if let Some((_, info)) = self.camaras.get(self.camara) {
            for m in &info.modos {
                // Un chorro sin cuadros (TS, DV) no tiene medidas ni se ve aquí.
                if m.ancho != 0 && !self.modos.contains(&(m.ancho, m.alto)) {
                    self.modos.push((m.ancho, m.alto));
                }
            }
        }
        self.modos.sort_by_key(|&(w, h)| core::cmp::Reverse(u64::from(w) * u64::from(h)));
        // De entrada, el mayor que no pase de 1280×720.
        self.modo = self.modos.iter().position(|&(w, h)| w <= 1280 && h <= 720).unwrap_or(0);
    }

    fn ver(&mut self) {
        self.parar_camara();
        let (Some(&(n, _)), Some(&(ancho, alto))) = (self.camaras.get(self.camara), self.modos.get(self.modo)) else {
            self.estado = String::from("No hay ninguna cámara");
            return;
        };
        let pedido = Pedido { formato: Formato::Bgrx32, ancho, alto, intervalo: 0 };
        let abierto = self.c.abrir(n, &pedido, 4).and_then(|f| {
            self.c.empezar(f.id)?;
            Ok(f)
        });
        match abierto {
            Ok(f) => {
                self.estado = format!("{}×{}", f.abierto.ancho, f.abierto.alto);
                self.flujo = Some(f);
                self.fuentes = true;
            }
            Err(r) => self.negado(r.texto, Clase::Camara, Reintento::Ver),
        }
    }

    fn parar_camara(&mut self) {
        if let Some(f) = self.flujo.take() {
            if let Err(r) = self.c.cerrar(f.id) {
                self.estado = r.texto;
            }
            self.imagen = None;
            self.fuentes = true;
        }
    }

    fn mostrar(&mut self, pixeles: Vec<u32>, ancho: u32, alto: u32) {
        self.serie = self.serie.wrapping_add(1);
        self.imagen = Some(Imagen { ancho, alto, serie: self.serie, pixeles: Rc::new(pixeles) });
    }

    /// Los cuadros que llegaron: se muestra el último.
    fn cuadros(&mut self) {
        let Some(f) = &self.flujo else { return };
        let (mut ultimo, mut fallo) = (None, None);
        for _ in 0..32 {
            match f.sucesos.esperar(Instante::ahora().plazo()) {
                Ok(Aviso::Cuadro { indice, largo, defectuoso, .. }) => {
                    let sobra = if defectuoso { Some(indice) } else { ultimo.replace((indice, largo)).map(|x: (u32, usize)| x.0) };
                    if let Some(i) = sobra
                        && let Err(r) = self.c.devolver(f.id, i)
                    {
                        fallo = Some(r.texto);
                    }
                }
                Ok(Aviso::Fallo { texto, .. }) => fallo = Some(texto),
                Ok(_) => {}
                Err(r) if matches!(r.error, Error::PlazoVencido | Error::DebeEsperar) => break,
                Err(r) => {
                    fallo = Some(r.texto);
                    break;
                }
            }
        }
        let mut cuadro = None;
        if let Some((indice, largo)) = ultimo {
            let (ancho, alto, linea) = (f.abierto.ancho, f.abierto.alto, f.abierto.linea as usize);
            if let Some(b) = f.buferes.get(indice as usize) {
                let mut bytes = alloc::vec![0u8; largo.min(b.largo())];
                b.leer(&mut bytes);
                let util = ancho as usize * 4;
                let paso = linea.max(util).max(1);
                let mut pixeles = Vec::with_capacity(ancho as usize * alto as usize);
                for fila in bytes.chunks(paso).take(alto as usize) {
                    let Some(fila) = fila.get(..util) else { break };
                    pixeles.extend(fila.as_chunks::<4>().0.iter().map(|&p| u32::from_le_bytes(p)));
                }
                pixeles.resize(ancho as usize * alto as usize, 0);
                cuadro = Some((pixeles, ancho, alto));
            }
            if let Err(r) = self.c.devolver(f.id, indice) {
                fallo = Some(r.texto);
            }
        }
        if let Some((p, w, h)) = cuadro {
            self.mostrar(p, w, h);
        }
        if let Some(t) = fallo {
            self.parar_camara();
            self.estado = t;
        }
    }

    fn pedir_foto(&mut self) {
        let Some((n, info)) = self.camaras.get(self.camara) else {
            self.estado = String::from("No hay ninguna cámara");
            return;
        };
        // La foto fija del aparato si la tiene en JPEG; si no, un cuadro.
        let fija = info.fotos.iter().any(|m| m.formato == Formato::Mjpeg);
        let jpeg = fija || info.modos.iter().any(|m| m.formato == Formato::Mjpeg);
        let (ancho, alto) = if fija { (0, 0) } else { self.modos.get(self.modo).copied().unwrap_or((0, 0)) };
        let formato = if jpeg { Formato::Mjpeg } else { Formato::Bgrx32 };
        match self.c.foto(*n, &Pedido { formato, ancho, alto, intervalo: 0 }) {
            Ok(s) => {
                self.estado = String::from("Tomando la foto…");
                self.foto = Some(s);
                self.fuentes = true;
            }
            Err(r) => self.negado(r.texto, Clase::Camara, Reintento::Foto),
        }
    }

    /// La carpeta de la persona, o la raíz si no se sabe.
    fn carpeta(&self) -> String {
        match self.s.sistema.estado() {
            Ok(e) => format!("/personas/{}", e.persona),
            Err(_) => String::new(),
        }
    }

    fn guardar(&mut self, datos: &[u8], extension: &str) {
        let disco = match self.s.archivos.manija().duplicar_igual() {
            Ok(m) => archivos::Cliente::nuevo(nv::Canal::desde_manija(m)),
            Err(e) => return self.estado = format!("La foto no se guardó: el canal de archivos: {}", e.nombre()),
        };
        let carpeta = self.carpeta();
        let ruta = (1..10_000u32)
            .map(|i| format!("{}/foto-{}.{}", carpeta, i, extension))
            .find(|r| disco.atributos(r).is_err());
        self.estado = match ruta {
            Some(r) => match disco.escribir_archivo(&r, datos, 0o644) {
                Ok(()) => format!("Guardada en {}", r),
                Err(e) => format!("La foto no se guardó en {}: {}", r, e),
            },
            None => String::from("La foto no se guardó: sobran fotos en la carpeta"),
        };
    }

    fn llego_foto(&mut self) {
        let Some(s) = &self.foto else { return };
        let (abierto, datos) = match s.esperar(Instante::ahora().plazo()) {
            Ok(Aviso::Foto { abierto, datos, .. }) => (abierto, datos),
            Ok(Aviso::Fallo { texto, .. }) => {
                (self.foto, self.fuentes, self.estado) = (None, true, texto);
                return;
            }
            Ok(_) => return,
            Err(r) if matches!(r.error, Error::PlazoVencido | Error::DebeEsperar) => return,
            Err(r) => {
                (self.foto, self.fuentes, self.estado) = (None, true, format!("La foto no llegó: {}", r.texto));
                return;
            }
        };
        (self.foto, self.fuentes) = (None, true);
        let mut bytes = alloc::vec![0u8; datos.largo()];
        datos.leer(&mut bytes);
        if abierto.formato == Formato::Mjpeg {
            return self.guardar(&camara::mjpeg::con_tablas(&bytes), "jpg");
        }
        match camara::bmp::de_bgrx(abierto.ancho, abierto.alto, abierto.linea, &bytes) {
            Some(b) => self.guardar(&b, "bmp"),
            None => self.estado = String::from("La foto llegó más corta que sus medidas"),
        }
    }

    fn sintonizar(&mut self) {
        self.parar_tv();
        self.programas.clear();
        let Some(&(n, _)) = self.frontales.get(self.frontal) else {
            self.estado = String::from("No hay ningún sintonizador");
            return;
        };
        let Some(hz) = hercios(&self.frecuencia.valor()) else {
            self.estado = String::from("La frecuencia va en MHz, como 514 o 474.166");
            return;
        };
        let (sistema, _) = SISTEMAS[self.sistema % SISTEMAS.len()];
        let mut p = camara::canales::parametros(sistema, hz);
        if let Some(l) = &mut p.lnb {
            l.voltios = if self.vertical { 13 } else { 18 };
        }
        match self.c.sintonizar(n, &p) {
            Ok(()) => {
                self.estado = String::from("Sintonizado: «Programas» lee lo que trae el canal");
            }
            Err(r) => self.negado(r.texto, Clase::Television, Reintento::Sintonizar),
        }
    }

    fn leer_programas(&mut self) {
        let Some(&(n, _)) = self.frontales.get(self.frontal) else { return };
        match self.c.programas(n) {
            Ok(p) => {
                self.estado = format!("{} programas", p.len());
                self.programas = p;
                self.lista = Lista::default();
            }
            Err(r) if r.error == Error::DebeEsperar && quien_pregunta(&r.texto).is_none() => {
                self.estado = String::from("Las tablas del canal todavía no llegan: vuelva a pedirlas");
            }
            Err(r) => self.negado(r.texto, Clase::Television, Reintento::Programas),
        }
    }

    fn parar_tv(&mut self) {
        (self.tv, self.sonido) = (None, None);
        if let Some((flujo, _)) = self.ts.take() {
            if let Err(r) = self.c.cerrar(flujo) {
                self.estado = r.texto;
            }
            self.imagen = None;
            self.fuentes = true;
        }
    }

    fn ver_programa(&mut self, i: usize) {
        self.parar_tv();
        let (Some(&(n, _)), Some(p)) = (self.frontales.get(self.frontal), self.programas.get(i)) else { return };
        // El video que se sabe leer: MPEG-2 o H.264. La radio va sin él.
        let video = p.flujos.iter().find(|f| matches!(f.tipo, 1 | 2 | 0x1b | 0x24)).map(|v| (v.tipo, v.pid));
        let audio = tv_sonido::elegir(&p.flujos);
        if video.is_none() && audio.is_none() {
            self.estado = String::from("Ese programa no trae video ni un audio que se sepa tocar");
            return;
        }
        let numero = p.numero;
        let reproductor = video.map(|(tipo, pid)| {
            self.s
                .sistema
                .canal(sesion::VIDEO)
                .map_err(|f| format!("el servicio de video no se alcanza: {}", f))
                .and_then(|c| Reproductor::nuevo(Video::nuevo(c), tipo, pid))
        });
        let reproductor = match reproductor.transpose() {
            Ok(r) => r,
            Err(t) => return self.estado = t,
        };
        // Sin sonido se sigue viendo, diciendo por qué.
        let mut aviso = String::from(if audio.is_none() {
            "Viendo sin sonido: el audio de este programa (AAC o E-AC-3) no se decodifica"
        } else if reproductor.is_none() {
            "Escuchando"
        } else {
            "Viendo"
        });
        let sonido = audio.and_then(|(norma, pid)| match self.s.sistema.canal(sesion::SONIDO) {
            Ok(c) => Some(Sonido::nuevo(sonido::Cliente::nuevo(c), norma, pid)),
            Err(f) => {
                aviso = format!("Sin sonido: el servicio de sonido no se alcanza: {}", f);
                None
            }
        });
        if reproductor.is_none() && sonido.is_none() {
            return self.estado = aviso;
        }
        match self.c.abrir_ts(n, numero, &[]).map_err(mal) {
            Ok(ts) => {
                self.ts = Some(ts);
                (self.tv, self.sonido) = (reproductor, sonido);
                self.fuentes = true;
                self.estado = aviso;
            }
            Err(t) => self.negado(t, Clase::Television, Reintento::VerPrograma(i)),
        }
    }

    fn transporte(&mut self) {
        let Some((_, sucesos)) = &self.ts else { return };
        let mut fallo = None;
        // Con tope: la ventana no deja de atenderse.
        for _ in 0..64 {
            match sucesos.esperar(Instante::ahora().plazo()) {
                Ok(Aviso::Ts { datos, .. }) => {
                    if let Some(s) = &mut self.sonido {
                        s.alimentar(&datos);
                    }
                    if let Some(tv) = &mut self.tv
                        && let Err(t) = tv.alimentar(&datos)
                    {
                        fallo = Some(t);
                        break;
                    }
                }
                Ok(Aviso::Fallo { texto, .. }) => fallo = Some(texto),
                Ok(_) => {}
                Err(r) if matches!(r.error, Error::PlazoVencido | Error::DebeEsperar) => break,
                Err(r) => {
                    fallo = Some(r.texto);
                    break;
                }
            }
        }
        if let Some(t) = fallo {
            self.parar_tv();
            self.estado = t;
        }
    }

    /// El sonido va con el reloj de la imagen; sin imagen, con el suyo.
    fn turno_de_sonido(&mut self) {
        let Some(s) = &mut self.sonido else { return };
        let reloj = self.tv.as_ref().and_then(Reproductor::reloj);
        if self.tv.is_none() || reloj.is_some() {
            s.sonar(monotonico(), reloj);
        }
        if !s.fallo.is_empty() {
            self.estado = core::mem::take(&mut s.fallo);
        }
    }

    fn turno_de_imagen(&mut self) {
        let Some(tv) = &mut self.tv else { return };
        let imagen = tv.imagen(monotonico());
        if !tv.fallo.is_empty() {
            self.estado = core::mem::take(&mut tv.fallo);
        }
        if let Some((p, w, h)) = imagen {
            self.mostrar(p, w, h);
        }
    }

    /// Un fallo de una operación; si es que falta decidir, se pregunta.
    fn negado(&mut self, texto: String, clase: Clase, que: Reintento) {
        let Some(programa) = quien_pregunta(&texto).map(String::from) else {
            self.estado = texto;
            return;
        };
        let pregunta = format!(
            "«{}» quiere usar {}. Lo que se conteste queda guardado; para decirlo, escriba la clave del super sudo.",
            programa,
            clase.nombre()
        );
        self.pedir_clave(pregunta, &["Permitir", "Negar", "Ahora no"], Para::Pregunta(programa, clase, que));
    }

    fn pedir_clave(&mut self, mut texto: String, botones: &[&'static str], para: Para) {
        self.soltar_dedo();
        self.dedo = Dedo::pedir(&self.s.ancla, proteccion::APARATOS, 1);
        if self.dedo.is_some() {
            texto = format!("{}\n{}", texto, dedo::AVISO);
        }
        let mut campo = Campo::nuevo("");
        campo.oculto = true;
        self.dialogo = Some((Dialogo::nuevo("Super sudo", texto, Some(campo), botones), para));
    }

    fn soltar_dedo(&mut self) {
        if let Some(d) = self.dedo.take() {
            d.soltar(&self.s.ancla);
        }
    }

    fn contestar(&mut self, boton: usize) {
        let Some((d, para)) = self.dialogo.take() else { return };
        self.soltar_dedo();
        // El último botón es para dejarlo.
        let decision = match (&para, boton) {
            (Para::Pregunta(..), 0) => Some(Decision::Permitir),
            (Para::Pregunta(..), 1) => Some(Decision::Negar),
            (Para::Pregunta(..), _) => return,
            (_, 0) => None,
            _ => return,
        };
        let clave = d.campo.as_ref().map(Campo::valor).unwrap_or_default();
        if let Err(f) = self.s.ancla.levantar(proteccion::APARATOS, 1, clave.as_bytes()) {
            self.estado = format!("El super sudo no se levantó: {}", f);
            return;
        }
        self.con_dueno(para, decision);
    }

    /// Si el dedo levantó, sigue lo que el diálogo pedía.
    fn mirar_dedo(&mut self) {
        let Some(dedo) = &mut self.dedo else { return };
        match dedo.mirar(&self.s.ancla) {
            Mirada::Sigue => {}
            Mirada::No(texto) => {
                self.dedo = None;
                self.estado = format!("El dedo no sirvió ({}): escriba la clave", texto);
            }
            Mirada::Levantado => {
                self.dedo = None;
                if let Some((_, para)) = self.dialogo.take() {
                    let decision = matches!(para, Para::Pregunta(..)).then_some(Decision::Permitir);
                    self.con_dueno(para, decision);
                }
            }
        }
    }

    /// Con el super sudo ya levantado: la conexión del dueño, lo pedido y la
    /// lista al día. Al acabar se baja.
    fn con_dueno(&mut self, para: Para, decision: Option<Decision>) {
        let hecho = self.pedir_al_dueno(&para, decision);
        if let Err(f) = self.s.ancla.bajar() {
            self.estado = format!("El super sudo no se pudo bajar: {}", f);
        }
        match (hecho, para) {
            (Err(t), _) => self.estado = t,
            (Ok(()), Para::Pregunta(_, _, que)) if decision == Some(Decision::Permitir) => match que {
                Reintento::Ver => self.ver(),
                Reintento::Foto => self.pedir_foto(),
                Reintento::Sintonizar => self.sintonizar(),
                Reintento::Programas => self.leer_programas(),
                Reintento::VerPrograma(i) => self.ver_programa(i),
            },
            (Ok(()), _) => {}
        }
    }

    fn pedir_al_dueno(&mut self, para: &Para, decision: Option<Decision>) -> Result<(), String> {
        let canal = self.s.sistema.canal(sesion::CAMARA_ENTERO).map_err(|f| format!("{}", f))?;
        let c = Cliente::nuevo(canal);
        match para {
            Para::Leer => {}
            Para::Fijar(programa, clase, d) => c.fijar_permiso(programa, *clase, *d).map_err(mal)?,
            Para::Pregunta(programa, clase, _) => c.fijar_permiso(programa, *clase, decision).map_err(mal)?,
        }
        let mut lista: Vec<Permiso> = c
            .pedidos()
            .map_err(mal)?
            .into_iter()
            .map(|(programa, clase)| Permiso { programa, clase, decision: None })
            .collect();
        let dichos = c.permisos().map_err(mal)?;
        lista.extend(dichos.into_iter().map(|(programa, clase, d)| Permiso { programa, clase, decision: Some(d) }));
        self.permisos = lista;
        Ok(())
    }

    /// Todos los de la vista: `(nombre, texto, qué)`.
    fn todos(&self) -> Vec<(&'static str, String, Boton)> {
        let mut b: Vec<(&'static str, String, Boton)> =
            [("camara", "Cámara", Vista::Camara), ("tv", "Televisión", Vista::Tv), ("permisos", "Permisos", Vista::Permisos)]
                .into_iter()
                .map(|(n, t, v)| (n, String::from(t), Boton::Vista(v)))
                .collect();
        match self.vista {
            Vista::Camara => {
                let nombre = self.camaras.get(self.camara).map_or("sin cámaras", |c| c.1.nombre.as_str());
                b.push(("dispositivo", format!("{} ▸", nombre), Boton::Camara));
                if let Some((w, h)) = self.modos.get(self.modo) {
                    b.push(("modo", format!("{}×{} ▸", w, h), Boton::Modo));
                }
                b.push(("ver", String::from(if self.flujo.is_some() { "Parar" } else { "Ver" }), Boton::Ver));
                b.push(("foto", String::from("Foto"), Boton::Foto));
            }
            Vista::Tv => {
                let nombre = self.frontales.get(self.frontal).map_or("sin sintonizador", |f| f.1.nombre.as_str());
                b.push(("sintonizador", format!("{} ▸", nombre), Boton::Sintonizador));
                let (sistema, texto) = SISTEMAS[self.sistema % SISTEMAS.len()];
                b.push(("sistema", format!("{} ▸", texto), Boton::Sistema));
                if matches!(sistema, Sistema::DvbS | Sistema::DvbS2) {
                    b.push(("polarizacion", String::from(if self.vertical { "vertical" } else { "horizontal" }), Boton::Polarizacion));
                }
                b.push(("sintonizar", String::from("Sintonizar"), Boton::Sintonizar));
                b.push(("programas", String::from("Programas"), Boton::Programas));
                if self.ts.is_some() {
                    b.push(("parar", String::from("Parar"), Boton::Parar));
                }
            }
            Vista::Permisos => {
                b.push(("ver_permisos", String::from("Ver permisos"), Boton::Permisos));
                for (n, t, d) in [
                    ("permitir", "Permitir", Some(Decision::Permitir)),
                    ("negar", "Negar", Some(Decision::Negar)),
                    ("preguntar", "Preguntar", Some(Decision::Preguntar)),
                    ("olvidar", "Olvidar", None),
                ] {
                    b.push((n, String::from(t), Boton::Decidir(d)));
                }
            }
        }
        b
    }

    /// Los que se ven, en su orden.
    fn botones(&self) -> Vec<(&'static str, String, Boton)> {
        let todos = self.todos();
        match &self.opciones.botones {
            None => todos,
            Some(v) => v.iter().filter_map(|n| todos.iter().find(|b| b.0 == n).cloned()).collect(),
        }
    }

    /// Lo que pida un atajo o un clic, esté o no su botón.
    fn pedida(&mut self, nombre: &str) {
        if nombre == "ver_programa" {
            if self.vista == Vista::Tv {
                self.ver_programa(self.lista.elegido);
            }
        } else if let Some(b) = self.todos().into_iter().find(|b| b.0 == nombre) {
            self.pulsar(b.2);
        }
    }

    /// Los botones, el campo de la frecuencia, la lista y lo que queda.
    fn partes(&self, escena: &Escena) -> (Vec<(Rect, String, Boton)>, Rect, Rect, Rect, Rect) {
        let botones = self.botones();
        let textos: Vec<String> = botones.iter().map(|b| escena.estilos.rotulo(&b.1).into_owned()).collect();
        let (em, renglon) = (escena.em(), escena.renglon());
        let l = repartir(&self.opciones.partes, todo(escena), |p| match p {
            "botones" => botonera(escena, &textos).1,
            "estado" => renglon + em / 2,
            _ => 0,
        });
        let franja = parte(&l, "botones");
        let botones = if franja.vacio() {
            Vec::new()
        } else {
            botonera_en(escena, &textos, franja.y).0.into_iter().zip(botones).map(|(r, (_, t, b))| (r, t, b)).collect()
        };
        let p = parte(&l, "estado");
        let estado = if p.vacio() { p } else { Rect::nuevo(em, p.y, escena.ancho - 2 * em, renglon) };
        let contenido = parte(&l, "contenido");
        let mut y = contenido.y;
        let mut campo = Rect::default();
        if self.vista == Vista::Tv && !contenido.vacio() {
            let alto = alto_boton(escena);
            campo = Rect::nuevo(em, y, 14 * em, alto);
            y += alto + em / 2;
        }
        let resto = Rect::nuevo(em / 2, y, escena.ancho - em, (contenido.abajo() - y - em / 2).max(0));
        let (lista, imagen) = match self.vista {
            Vista::Camara => (Rect::default(), resto),
            Vista::Tv => {
                let ancho = (resto.ancho / 3).min(32 * em);
                (
                    Rect::nuevo(resto.x, resto.y, ancho, resto.alto),
                    Rect::nuevo(resto.x + ancho + em / 2, resto.y, resto.ancho - ancho - em / 2, resto.alto),
                )
            }
            Vista::Permisos => (resto, Rect::default()),
        };
        (botones, estado, campo, lista, imagen)
    }

    fn filas(&self) -> usize {
        match self.vista {
            Vista::Camara => 0,
            Vista::Tv => self.programas.len(),
            Vista::Permisos => self.permisos.len(),
        }
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let (botones, estado, campo, area, pantalla) = self.partes(&escena);
        for (r, texto, b) in &botones {
            boton(&mut escena, *r, texto, matches!(b, Boton::Vista(v) if *v == self.vista));
        }
        barra_estado(&mut escena, estado, self.estado.clone(), Some(t.acento));
        if self.vista == Vista::Tv {
            self.frecuencia.dibujar(&mut escena, campo, self.escribiendo);
            let ayuda = Rect::nuevo(campo.derecha() + escena.em(), campo.y, 12 * escena.em(), campo.alto);
            escena.texto(ayuda, "MHz", t.tenue);
        }
        let total = self.filas();
        if self.vista != Vista::Camara {
            self.lista.ajustar(total, Lista::visibles(area, escena.alto_fila()));
            let (vista, programas, permisos) = (self.vista, &self.programas, &self.permisos);
            self.lista.dibujar(&mut escena, area, total, |e, i, r| {
                let texto = match vista {
                    Vista::Tv => programas.get(i).map(|p| {
                        let canal = p.virtual_.map(|(a, b)| format!("{}.{} ", a, b)).unwrap_or_default();
                        let nombre = if p.nombre.is_empty() { format!("programa {}", p.numero) } else { p.nombre.clone() };
                        format!("{}{}", canal, nombre)
                    }),
                    _ => permisos.get(i).map(|p| {
                        let quien = if p.programa.is_empty() { "(los demás)" } else { &p.programa };
                        match p.decision {
                            Some(d) => format!("{} · {} · {}", quien, p.clase.palabra(), d.palabra()),
                            None => format!("{} · {} · está pidiendo permiso", quien, p.clase.palabra()),
                        }
                    }),
                };
                let color = if permisos.get(i).is_some_and(|p| vista == Vista::Permisos && p.decision.is_none()) {
                    e.tema.acento
                } else {
                    e.tema.texto
                };
                e.texto(r.encoger(e.em() / 2), texto.unwrap_or_default(), color);
            });
            if total == 0 && !area.vacio() {
                let vacio = if self.vista == Vista::Tv {
                    "Sin programas"
                } else {
                    "«Ver permisos» los muestra y cambia (pide el super sudo)"
                };
                escena.texto(Rect::nuevo(area.x, area.y, area.ancho, escena.renglon()), vacio, t.tenue);
            }
        }
        if let Some(i) = &self.imagen
            && self.vista != Vista::Permisos
            && !pantalla.vacio()
        {
            escena.poner(i.caber(pantalla), crate::base::Pieza::Imagen(i.clone()));
        }
        if let Some((d, _)) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }

    fn pulsar(&mut self, b: Boton) {
        match b {
            Boton::Vista(v) => {
                if v != self.vista {
                    // Lo que no se ve no captura.
                    self.parar_camara();
                    self.parar_tv();
                    self.imagen = None;
                    self.estado.clear();
                    self.lista = Lista::default();
                    self.vista = v;
                    self.medir();
                }
            }
            Boton::Camara => {
                if !self.camaras.is_empty() {
                    let viendo = self.flujo.is_some();
                    self.parar_camara();
                    self.camara = (self.camara + 1) % self.camaras.len();
                    self.elegir_camara();
                    if viendo {
                        self.ver();
                    }
                }
            }
            Boton::Modo => {
                if !self.modos.is_empty() {
                    self.modo = (self.modo + 1) % self.modos.len();
                    if self.flujo.is_some() {
                        self.ver();
                    }
                }
            }
            Boton::Ver => {
                if self.flujo.is_some() {
                    self.parar_camara();
                } else {
                    self.ver();
                }
            }
            Boton::Foto => self.pedir_foto(),
            Boton::Sintonizador => {
                if !self.frontales.is_empty() {
                    self.parar_tv();
                    self.programas.clear();
                    self.frontal = (self.frontal + 1) % self.frontales.len();
                }
            }
            Boton::Sistema => self.sistema = (self.sistema + 1) % SISTEMAS.len(),
            Boton::Polarizacion => self.vertical = !self.vertical,
            Boton::Sintonizar => self.sintonizar(),
            Boton::Programas => self.leer_programas(),
            Boton::Parar => self.parar_tv(),
            Boton::Permisos => {
                let texto = String::from("Ver quién puede usar las cámaras y la televisión pide la clave del super sudo.");
                self.pedir_clave(texto, &["Seguir", "Cancelar"], Para::Leer);
            }
            Boton::Decidir(d) => {
                let Some(p) = self.permisos.get(self.lista.elegido) else { return };
                let quien = if p.programa.is_empty() { "los demás" } else { &p.programa };
                let texto = format!("Cambiar lo que puede «{}» con {}.", quien, p.clase.nombre());
                let para = Para::Fijar(p.programa.clone(), p.clase, d);
                self.pedir_clave(texto, &["Seguir", "Cancelar"], para);
            }
        }
    }

    fn tecla(&mut self, t: &Tecla, app: &App) {
        if self.escribiendo {
            if t.es_entrar() {
                self.escribiendo = false;
                self.sintonizar();
            } else if t.codigo == tecla::ESCAPE {
                self.escribiendo = false;
            } else {
                self.frecuencia.tecla(t, &app.esc);
            }
            return;
        }
        if let Some(a) = app.atajo(t, &ATAJOS) {
            return self.pedida(&a);
        }
        let escena = app.escena();
        let area = self.partes(&escena).3;
        let (total, visibles) = (self.filas(), Lista::visibles(area, escena.alto_fila()));
        if self.lista.tecla(t, total, visibles) {
            return;
        }
        if t.es_entrar() && self.vista == Vista::Tv {
            self.ver_programa(self.lista.elegido);
        }
    }

    fn suceso(&mut self, s: &Suceso, app: &App) {
        if *s == Suceso::Tema {
            self.opciones = Opciones::de(app);
            return;
        }
        let escena = app.escena();
        if let Some((d, _)) = &mut self.dialogo {
            if let Some(b) = d.suceso(&escena, s, &app.esc) {
                self.contestar(b);
            }
            return;
        }
        let (botones, _, campo, area, _) = self.partes(&escena);
        match s {
            Suceso::Tecla(t) if t.presionada => self.tecla(t, app),
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(s) else { return };
                if m.pulsado(IZQUIERDO) {
                    self.escribiendo = m.en(campo);
                    if let Some((_, _, b)) = botones.iter().find(|x| m.en(x.0)) {
                        return self.pulsar(*b);
                    }
                }
                if m.en(campo) || self.escribiendo {
                    self.frecuencia.raton(campo, escena.em(), m);
                }
                if self.vista != Vista::Camara {
                    let total = self.filas();
                    let barra = ancho_desplazamiento(&escena);
                    if let Some(c) = self.lista.raton(area, escena.alto_fila(), barra, total, m) {
                        let doble = if self.vista == Vista::Tv { "ver_programa" } else { "" };
                        self.pedida(&app.clic(&c, ["", doble, "", ""]));
                    }
                }
            }
            Suceso::Rueda { pasos, .. } => {
                let visibles = Lista::visibles(area, escena.alto_fila());
                self.lista.rueda(*pasos, self.filas(), visibles);
            }
            _ => {}
        }
    }

    /// Un puerto con todo lo que hay que vigilar ahora.
    fn puerto(&self, app: &App) -> Result<Puerto, String> {
        let puerto = Puerto::crear().map_err(|e| format!("no se pudo crear el puerto: {}", e.nombre()))?;
        app.observar(&puerto, 4).map_err(|e| format!("no se pudo esperar: {}", e.nombre()))?;
        let fuentes = [
            Some(&app.v.sucesos),
            self.flujo.as_ref().map(|f| &f.sucesos.canal),
            self.foto.as_ref().map(|s| &s.canal),
            self.ts.as_ref().map(|t| &t.1.canal),
        ];
        for (i, canal) in fuentes.into_iter().enumerate() {
            if let Some(c) = canal {
                puerto
                    .observar(c.manija(), i as u64, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
                    .map_err(|e| format!("no se pudo esperar: {}", e.nombre()))?;
            }
        }
        Ok(puerto)
    }
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Cámara y TV", 800, 600)?;
    let canal = s.sistema.canal(sesion::CAMARA).map_err(|f| format!("el servicio de cámaras no se alcanza: {}", f))?;
    let mut x = Ventana {
        s,
        c: Cliente::nuevo(canal),
        vista: Vista::Camara,
        imagen: None,
        serie: 0,
        estado: String::new(),
        camaras: Vec::new(),
        camara: 0,
        modos: Vec::new(),
        modo: 0,
        flujo: None,
        foto: None,
        frontales: Vec::new(),
        frontal: 0,
        sistema: 0,
        vertical: false,
        frecuencia: Campo::nuevo("514"),
        escribiendo: false,
        programas: Vec::new(),
        ts: None,
        tv: None,
        sonido: None,
        permisos: Vec::new(),
        dialogo: None,
        dedo: None,
        lista: Lista::default(),
        fuentes: false,
        opciones: Opciones::de(&app),
    };
    if let Some(f) = app.opcion("frecuencia") {
        x.frecuencia = Campo::nuevo(f);
    }
    x.medir();
    if x.camaras.is_empty() {
        x.estado = String::from("No se ve ninguna cámara todavía");
    } else if app.si("ver_al_abrir", true) {
        x.ver();
    }
    let mut puerto = x.puerto(&app)?;
    x.fuentes = false;
    let mut proxima = Instante::ahora().mas(app.cada(CADA));
    loop {
        if proxima.vencido() {
            x.medir();
            proxima = Instante::ahora().mas(app.cada(CADA));
        }
        x.dibujar(&mut app);
        if x.fuentes {
            puerto = x.puerto(&app)?;
            x.fuentes = false;
        }
        // Con cuadros de televisión esperando su momento se despierta a menudo.
        let plazo = if x.tv.as_ref().is_some_and(Reproductor::esperando) || x.sonido.as_ref().is_some_and(Sonido::esperando) {
            Instante::ahora().mas(Duracion::desde_ms(5)).plazo()
        } else {
            x.dedo.as_ref().map_or_else(|| proxima.plazo(), Dedo::plazo)
        };
        match puerto.esperar_uno(plazo) {
            Ok(_) | Err(Error::PlazoVencido) => {}
            Err(e) => return Err(format!("al esperar: {}", e.nombre())),
        }
        for suceso in app.pendientes().map_err(|e| format!("se perdió la ventana: {}", e.nombre()))? {
            if suceso == Suceso::Cerrar {
                x.soltar_dedo();
                x.parar_camara();
                x.parar_tv();
                app.cerrar();
                return Ok(());
            }
            x.suceso(&suceso, &app);
        }
        x.mirar_dedo();
        x.cuadros();
        x.llego_foto();
        x.transporte();
        x.turno_de_imagen();
        x.turno_de_sonido();
    }
}
