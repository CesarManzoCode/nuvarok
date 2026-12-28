//! La terminal del intérprete: teclas, ctrl+C mientras corre una orden y la
//! edición del renglón. Sin terminal (con `-c`) escribe en la del núcleo.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use biblioteca as nv;
use entorno::terminal::{Entrada, Terminal, tecla};
use entorno::{Tecla, sesion};
use interprete::completar::{self, Sitio};
use nv::interfaz::{PLAZO_INFINITO, modo_espera, senales};
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, Puerto};

pub const CORTADO: &str = "cortado con ctrl+C";

pub struct Consola {
    pub terminal: Option<Terminal>,
    /// Lo tecleado mientras corría una orden.
    pendientes: RefCell<VecDeque<Tecla>>,
    cortado: Cell<bool>,
    historia: RefCell<Vec<String>>,
}

/// Una clave que se borra de la memoria al soltarla.
pub struct Clave(pub Vec<u8>);

impl Drop for Clave {
    fn drop(&mut self) {
        for b in self.0.iter_mut() {
            // SEGURIDAD: referencia válida y exclusiva; volátil para que no se
            // omita por no leerse después.
            unsafe { core::ptr::write_volatile(b, 0) };
        }
    }
}

impl Consola {
    pub fn nueva(terminal: Option<Terminal>) -> Consola {
        Consola { terminal, pendientes: RefCell::new(VecDeque::new()), cortado: Cell::new(false), historia: RefCell::new(Vec::new()) }
    }

    pub fn escribir(&self, texto: &str) {
        match &self.terminal {
            Some(t) => t.escribir(texto),
            None => {
                let _ = nv::consola::escribir(texto);
            }
        }
    }

    pub fn tamano(&self) -> (usize, usize) {
        let (c, f) = self.terminal.as_ref().map_or((80, 25), Terminal::tamano);
        (c as usize, f as usize)
    }

    fn la_terminal(&self) -> Result<&Terminal, String> {
        self.terminal.as_ref().ok_or_else(|| String::from("hace falta una terminal y esta orden corre sin ninguna"))
    }

    pub fn empezar_orden(&self) {
        self.cortado.set(false);
    }

    /// Como si se hubiera pulsado ctrl+C: no corre lo que quedaba del renglón.
    pub fn cortar(&self) {
        self.cortado.set(true);
    }

    /// Recoge sin esperar lo que se haya tecleado; `Err` si hubo ctrl+C.
    pub fn seguir(&self) -> Result<(), String> {
        if let Some(t) = &self.terminal {
            while let Ok(e) = t.leer(plazo_en(Duracion::desde_ns(0))) {
                if let Entrada::Tecla(k) = e
                    && k.presionada
                {
                    if k.es_ctrl('c') {
                        self.cortado.set(true);
                        self.pendientes.borrow_mut().clear();
                    } else {
                        self.pendientes.borrow_mut().push_back(k);
                    }
                }
            }
        }
        if self.cortado.get() { Err(String::from(CORTADO)) } else { Ok(()) }
    }

    /// La tecla que ya esté esperando, sin esperar ninguna. ctrl+C llega como
    /// cualquier otra: es para lo que se la pasa a quien está al otro lado.
    pub fn tecla_ya(&self) -> Option<Tecla> {
        if let Some(t) = self.pendientes.borrow_mut().pop_front() {
            return Some(t);
        }
        let terminal = self.terminal.as_ref()?;
        while let Ok(e) = terminal.leer(plazo_en(Duracion::desde_ns(0))) {
            if let Entrada::Tecla(k) = e
                && k.presionada
            {
                return Some(k);
            }
        }
        None
    }

    /// Si entre lo tecleado mientras se esperaba está Enter (hay que haber
    /// llamado antes a `seguir`).
    pub fn entrar_pulsado(&self) -> bool {
        self.pendientes.borrow().iter().any(|t| t.es_entrar())
    }

    pub fn tecla(&self) -> Result<Tecla, String> {
        if let Some(t) = self.pendientes.borrow_mut().pop_front() {
            return Ok(t);
        }
        self.la_terminal()?.leer_tecla().map_err(|e| format!("la terminal no contesta: {}", e.nombre()))
    }

    /// Una respuesta escrita tras `pregunta`; ctrl+C corta la orden.
    pub fn preguntar(&self, pregunta: &str) -> Result<String, String> {
        self.pendientes.borrow_mut().clear();
        match self.la_terminal()?.leer_linea(pregunta, false) {
            Ok(Some(t)) => Ok(String::from(t.trim())),
            Ok(None) => Err(String::from(CORTADO)),
            Err(e) => Err(format!("la terminal no contesta: {}", e.nombre())),
        }
    }

    pub fn clave(&self, pregunta: &str) -> Result<Clave, String> {
        self.secreto(pregunta, true)
    }

    /// Como `clave`, pero se puede pedir que se vea lo que se teclea.
    pub fn secreto(&self, pregunta: &str, oculto: bool) -> Result<Clave, String> {
        self.pendientes.borrow_mut().clear();
        match self.la_terminal()?.leer_linea(pregunta, oculto) {
            Ok(Some(t)) => Ok(Clave(t.into_bytes())),
            Ok(None) => Err(String::from(CORTADO)),
            Err(e) => Err(format!("la terminal no contesta: {}", e.nombre())),
        }
    }

    /// Dos veces y tienen que ser iguales.
    pub fn clave_nueva(&self, que: &str) -> Result<Clave, String> {
        let primera = self.clave(&format!("{}: ", que))?;
        let segunda = self.clave(&format!("{} (otra vez): ", que))?;
        if primera.0 != segunda.0 {
            return Err(String::from("las dos no son iguales; no se cambió nada"));
        }
        if primera.0.is_empty() {
            return Err(String::from("no puede estar vacía"));
        }
        Ok(primera)
    }

    /// Antes de destruir: dice qué se pierde y exige un «si» escrito.
    pub fn confirmar(&self, que_se_pierde: &str) -> Result<(), String> {
        let r = self.preguntar(&format!("{}\n¿Seguir? Escriba «si»: ", que_se_pierde))?;
        if r == "si" || r == "sí" { Ok(()) } else { Err(String::from("no se hizo nada")) }
    }

    /// El siguiente renglón de órdenes. `None` cuando se pide salir (ctrl+D en
    /// un renglón vacío o la terminal cerrada). `completa` dice los candidatos
    /// de un sitio.
    pub fn renglon(&self, indicador: &str, ancho_indicador: usize, completa: &dyn Fn(&Sitio) -> Vec<String>) -> Option<String> {
        let mut ancho_indicador = ancho_indicador;
        let mut indicador = String::from(indicador);
        if ancho_indicador + 20 > self.tamano().0 {
            self.escribir(&indicador);
            self.escribir("\n");
            (indicador, ancho_indicador) = (String::from("$ "), 2);
        }
        let mut linea: Vec<char> = Vec::new();
        let mut pos = 0usize;
        let largo_historia = self.historia.borrow().len();
        let mut en = largo_historia;
        let mut desde = 0;
        // Segundo tabulador seguido: se enseñan las posibilidades.
        let mut tab_antes = false;
        loop {
            // Un renglón nunca pasa de una fila: se corre de lado.
            let ancho = self.tamano().0.saturating_sub(ancho_indicador + 1).max(1);
            desde = desde.min(pos).max((pos + 1).saturating_sub(ancho));
            let visible: String = linea.iter().skip(desde).take(ancho).collect();
            let atras = (linea.len() - desde).min(ancho) - (pos - desde);
            let mut s = format!("\r{}{}\x1b[K", indicador, visible);
            if atras > 0 {
                s.push_str(&format!("\x1b[{}D", atras));
            }
            self.escribir(&s);
            let t = self.tecla().ok()?;
            let era_tab = core::mem::replace(&mut tab_antes, t.codigo == tecla::TABULADOR);
            if t.es_entrar() {
                self.escribir("\n");
                let texto: String = linea.into_iter().collect();
                let mut h = self.historia.borrow_mut();
                if !texto.trim().is_empty() && h.last() != Some(&texto) {
                    h.push(texto.clone());
                }
                return Some(texto);
            } else if t.es_ctrl('c') {
                self.escribir("^C\n");
                return Some(String::new());
            } else if t.es_ctrl('d') && linea.is_empty() {
                self.escribir("\n");
                return None;
            } else if t.es_ctrl('u') {
                linea.drain(..pos);
                pos = 0;
            } else if t.es_ctrl('k') {
                linea.truncate(pos);
            } else if t.es_ctrl('w') {
                let fin = pos;
                while pos > 0 && linea[pos - 1] == ' ' {
                    pos -= 1;
                }
                while pos > 0 && linea[pos - 1] != ' ' {
                    pos -= 1;
                }
                linea.drain(pos..fin);
            } else if t.es_ctrl('l') {
                self.escribir("\x1b[2J");
            } else if t.codigo == tecla::RETROCESO {
                if pos > 0 {
                    pos -= 1;
                    linea.remove(pos);
                }
            } else if t.codigo == tecla::SUPRIMIR || t.es_ctrl('d') {
                if pos < linea.len() {
                    linea.remove(pos);
                }
            } else if t.codigo == tecla::IZQUIERDA {
                pos = pos.saturating_sub(1);
            } else if t.codigo == tecla::DERECHA {
                pos = (pos + 1).min(linea.len());
            } else if t.codigo == tecla::INICIO || t.es_ctrl('a') {
                pos = 0;
            } else if t.codigo == tecla::FIN || t.es_ctrl('e') {
                pos = linea.len();
            } else if t.codigo == tecla::ARRIBA || t.codigo == tecla::ABAJO {
                let h = self.historia.borrow();
                en = if t.codigo == tecla::ARRIBA { en.saturating_sub(1) } else { (en + 1).min(h.len()) };
                linea = h.get(en).map(|r| r.chars().collect()).unwrap_or_default();
                pos = linea.len();
            } else if t.codigo == tecla::TABULADOR {
                let sitio = completar::sitio(&linea[..pos]);
                let candidatos = completa(&sitio);
                let comun = completar::comun(&candidatos);
                let unico = candidatos.len() == 1;
                if unico || comun.len() > sitio.palabra.len() {
                    let mut texto = completar::escapar(&comun, sitio.comilla);
                    // Tras un directorio se sigue escribiendo la ruta.
                    if unico && !comun.ends_with('/') {
                        texto.extend(sitio.comilla);
                        texto.push(' ');
                    }
                    let nuevo: Vec<char> = texto.chars().collect();
                    let largo = nuevo.len();
                    linea.splice(sitio.desde..pos, nuevo);
                    pos = sitio.desde + largo;
                } else if era_tab && !candidatos.is_empty() {
                    self.escribir("\n");
                    let cortos: Vec<&str> = candidatos
                        .iter()
                        .map(|c| &c[c.strip_suffix('/').unwrap_or(c).rfind('/').map_or(0, |i| i + 1)..])
                        .collect();
                    self.escribir(&columnas(&cortos, self.tamano().0));
                }
            } else if let (Some(c), false, false) = (t.caracter, t.ctrl, t.alt)
                && !c.is_control()
            {
                linea.insert(pos, c);
                pos += 1;
            }
        }
    }

    /// Presta la terminal a lo que habla por `canal` hasta que `fin` muestre
    /// alguna de `final_en`: lo que escribe va a `salida` (o a la pantalla).
    /// Con `matar`, ctrl+C termina ese proceso; sin él, se le pasa como tecla.
    pub fn atender(
        &self,
        canal: &Canal,
        (fin, final_en): (&nv::Manija, u32),
        matar: Option<&nv::Proceso>,
        mut salida: Option<&mut Vec<u8>>,
    ) -> Result<(), String> {
        const TECLADO: u64 = 1;
        const PROGRAMA: u64 = 2;
        const FIN: u64 = 3;
        let falla = |e: Error| format!("no se puede atender al programa: {}", e.nombre());
        let puerto = Puerto::crear().map_err(falla)?;
        puerto.observar(fin, FIN, final_en, modo_espera::NIVEL).map_err(falla)?;
        puerto.observar(canal, PROGRAMA, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL).map_err(falla)?;
        // Lo que el programa aún no recibió. No se espera a que haya lugar: él
        // puede estar esperando a que se lea lo que escribe.
        let mut entradas: VecDeque<Vec<u8>> = VecDeque::new();
        if let Some(t) = &self.terminal {
            let (c, f) = t.tamano();
            entradas.push_back(Entrada::Tamano(c, f).bytes());
            puerto.observar(t.canal(), TECLADO, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL).map_err(falla)?;
            for k in self.pendientes.borrow_mut().drain(..) {
                entradas.push_back(Entrada::Tecla(k).bytes());
            }
        }
        let mut pasar = |canal: &Canal| loop {
            match canal.leer() {
                Ok(m) => match salida.as_deref_mut() {
                    Some(s) => sin_secuencias(&m.datos, s),
                    None => self.escribir(&String::from_utf8_lossy(&m.datos)),
                },
                Err(e) => return e,
            }
        };
        loop {
            while let Some(m) = entradas.front() {
                match canal.escribir(m) {
                    Err(Error::DebeEsperar) => break,
                    // Entregado, o ya no hay quien lo reciba.
                    _ => drop(entradas.pop_front()),
                }
            }
            let plazo = if entradas.is_empty() { PLAZO_INFINITO } else { plazo_en(Duracion::desde_ms(20)) };
            let p = match puerto.esperar_uno(plazo) {
                Err(Error::PlazoVencido) => continue,
                otro => otro.map_err(falla)?,
            };
            match p.clave {
                PROGRAMA => {
                    if pasar(canal) != Error::DebeEsperar {
                        let _ = puerto.cancelar_espera(PROGRAMA);
                    }
                }
                TECLADO => {
                    let Some(t) = &self.terminal else { continue };
                    match (t.leer(plazo_en(Duracion::desde_ns(0))), matar) {
                        (Ok(Entrada::Tecla(k)), Some(proceso)) if k.es_ctrl('c') => {
                            self.cortado.set(true);
                            proceso.terminar(-1).map_err(|e| format!("ctrl+C: no se pudo terminar el programa: {}", e.nombre()))?;
                        }
                        (Ok(e), _) => entradas.push_back(e.bytes()),
                        (Err(Error::ParCerrado), _) => {
                            let _ = puerto.cancelar_espera(TECLADO);
                        }
                        (Err(_), _) => {}
                    }
                }
                _ => {
                    pasar(canal);
                    break;
                }
            }
        }
        Ok(())
    }

    /// Corre un programa con esta terminal por medio; ctrl+C lo termina.
    pub fn atender_programa(&self, canal: Canal, proceso: &nv::Proceso, salida: Option<&mut Vec<u8>>) -> Result<(), String> {
        self.atender(&canal, (proceso.manija(), senales::TERMINADO), Some(proceso), salida)?;
        if self.cortado.get() {
            return Err(String::from(CORTADO));
        }
        match proceso.codigo_salida() {
            Ok(0) => Ok(()),
            Ok(n) => Err(format!("el programa terminó con código {}", n)),
            Err(e) => Err(format!("no se supo cómo terminó el programa: {}", e.nombre())),
        }
    }

    /// El nombre del canal con el que un programa recibe la terminal.
    pub const CANAL: &str = sesion::TERMINAL;
}

/// El texto sin `ESC [ …` ni `\r`, para guardarlo.
fn sin_secuencias(datos: &[u8], salida: &mut Vec<u8>) {
    let mut i = 0;
    while i < datos.len() {
        if datos[i] == 0x1b && datos.get(i + 1) == Some(&b'[') {
            i += 2;
            while i < datos.len() && !(0x40..=0x7e).contains(&datos[i]) {
                i += 1;
            }
        } else if datos[i] != b'\r' {
            salida.push(datos[i]);
        }
        i += 1;
    }
}

/// Nombres en columnas del ancho de la terminal.
pub fn columnas<S: AsRef<str>>(nombres: &[S], ancho: usize) -> String {
    let mayor = nombres.iter().map(|n| n.as_ref().chars().count()).max().unwrap_or(0) + 2;
    let por_fila = (ancho / mayor.max(1)).max(1);
    let mut s = String::new();
    for (i, n) in nombres.iter().enumerate() {
        let n = n.as_ref();
        s.push_str(n);
        if (i + 1) % por_fila == 0 || i + 1 == nombres.len() {
            s.push('\n');
        } else {
            (n.chars().count()..mayor).for_each(|_| s.push(' '));
        }
    }
    s
}
