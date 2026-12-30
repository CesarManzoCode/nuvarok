//! La campana, el aviso de orden terminada, el parpadeo, lo que se abre en otro
//! programa y las sesiones.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::sesion;
use entorno::ventanas::NOMBRE_APLICACIONES;
use nv::Canal;

use super::panel::INTERPRETE;
use super::{Terminal, ahora};

/// El tono de la campana y lo que le falta por sonar.
pub struct Sonando {
    flujo: sonido::FlujoPropio,
    datos: Vec<u8>,
    puesto: usize,
    hasta: u64,
}

/// Lo más que dura un sonido de campana.
const SONIDO_MAXIMO: usize = 2 << 20;

/// (frecuencia, canales, muestras) de un WAV PCM de 16 bits.
fn wav(d: &[u8]) -> Option<(u32, u32, &[u8])> {
    if d.get(..4)? != b"RIFF" || d.get(8..12)? != b"WAVE" {
        return None;
    }
    let numero = |b: &[u8]| b.iter().rev().fold(0u32, |a, &x| a << 8 | u32::from(x));
    let (mut p, mut formato) = (12usize, None);
    while let Some(cabeza) = d.get(p..p.checked_add(8)?) {
        let largo = numero(&cabeza[4..]) as usize;
        let cuerpo = d.get(p + 8..(p + 8).checked_add(largo)?.min(d.len()))?;
        match &cabeza[..4] {
            b"fmt " => {
                let bits = numero(cuerpo.get(14..16)?);
                (numero(cuerpo.get(..2)?) == 1 && bits == 16).then_some(())?;
                formato = Some((numero(cuerpo.get(4..8)?), numero(cuerpo.get(2..4)?)));
            }
            b"data" => return formato.map(|(f, c)| (f, c, cuerpo)),
            _ => {}
        }
        p += 8 + largo + (largo & 1);
    }
    None
}

/// Un tono corto que se apaga.
fn tono() -> Vec<u8> {
    const MUESTRAS: i32 = 48_000 / 10;
    let mut v = Vec::with_capacity(MUESTRAS as usize * 4);
    for i in 0..MUESTRAS {
        // Onda triangular de 800 Hz.
        let fase = i % 60;
        let onda = if fase < 30 { fase * 400 - 6000 } else { 18_000 - fase * 400 };
        let m = (onda * (MUESTRAS - i) / MUESTRAS) as i16;
        v.extend_from_slice(&m.to_le_bytes());
        v.extend_from_slice(&m.to_le_bytes());
    }
    v
}

impl Terminal<'_> {
    fn archivos(&self) -> Option<archivos::Cliente> {
        let m = self.s.archivos.manija().duplicar_igual().ok()?;
        Some(archivos::Cliente::nuevo(Canal::desde_manija(m)))
    }

    pub(super) fn leer_archivo(&self, ruta: &str) -> Option<Vec<u8>> {
        self.archivos()?.leer_todo(ruta).ok().filter(|d| d.len() <= 32 << 20)
    }

    /// La carpeta de la persona.
    fn casa(&self) -> Option<String> {
        let m = self.s.usuarios.manija().duplicar_igual().ok()?;
        let u = usuarios::Cliente::nuevo(Canal::desde_manija(m));
        let yo = u.yo().ok()?;
        u.info_usuario(&yo.nombre).ok().map(|i| i.inicio)
    }

    fn abrir_programa(&mut self, argumentos: &[&str]) -> Result<(), String> {
        let c = self.app.esc.0.conectar_canal().map_err(|f| format!("no hay otra conexión con el escritorio: {}", f))?;
        self.s
            .sistema
            .lanzar(NOMBRE_APLICACIONES, argumentos, &[(sesion::ESCRITORIO, &c)])
            .map(drop)
            .map_err(|f| format!("no se pudo abrir: {}", f))
    }

    fn fallo(&mut self, texto: &str) {
        if let Some(p) = self.panel() {
            p.decir(texto);
        }
    }

    /// Corre una orden del intérprete sin mostrarla.
    fn correr_suelta(&mut self, orden: &str) {
        let Ok((nuestro, suyo)) = Canal::crear() else { return };
        match self.s.sistema.lanzar(INTERPRETE, &["-c", orden], &[(sesion::TERMINAL, &suyo)]) {
            Ok(_) => {
                if self.sueltos.len() >= 8 {
                    self.sueltos.remove(0);
                }
                self.sueltos.push(nuestro);
            }
            Err(f) => self.fallo(&format!("no se pudo correr «{}»: {}", orden, f)),
        }
    }

    pub(super) fn campana(&mut self, id: u32) {
        let Some(i) = self.indice(id) else { return };
        let c = self.paneles[i].op.campana.clone();
        let activo = self.activo() == id;
        if c.pestana && !(activo && self.app.foco) {
            self.paneles[i].campana = true;
            self.sucia = true;
        }
        if c.visual > 0 {
            self.destello = Some((id, ahora() + c.visual));
            self.paneles[i].vistos.clear();
            self.sucia = true;
        }
        if c.sonido && self.sonando.is_none() {
            self.sonar(&c.archivo);
        }
        if c.atencion && !self.app.foco {
            let titulo = String::from(self.paneles[i].titulo());
            self.avisar(&titulo, "Sonó la campana");
        }
        if !c.orden.is_empty() {
            self.correr_suelta(&c.orden);
        }
    }

    fn sonar(&mut self, archivo: &str) {
        let leido = (!archivo.is_empty()).then(|| self.archivos().and_then(|a| a.leer_todo(archivo).ok())).flatten();
        let propio = leido.as_deref().filter(|d| d.len() <= SONIDO_MAXIMO).and_then(wav);
        let (frecuencia, canales, datos) = match propio {
            Some((f, c, d)) => (f, c, d.to_vec()),
            None => (48_000, 2, tono()),
        };
        let Ok(canal) = self.s.sistema.canal(sesion::SONIDO) else { return };
        let formato = sonido::FormatoPcm { frecuencia, bits: 16, canales };
        let Ok(flujo) = sonido::FlujoPropio::abrir(sonido::Cliente::nuevo(canal), sonido::PREDETERMINADA, formato) else { return };
        let dura = datos.len() as u64 * 1000 / u64::from(frecuencia.max(1) * canales.clamp(1, 8) * 2);
        self.sonando = Some(Sonando { flujo, datos, puesto: 0, hasta: ahora() + dura + 200 });
    }

    pub(super) fn termino_orden(&mut self, id: u32, codigo: Option<i32>) {
        let Some(i) = self.indice(id) else { return };
        let p = &mut self.paneles[i];
        let Some(desde) = p.orden_desde.take() else { return };
        let segundos = desde.transcurrido().como_s();
        let c = p.op.campana.clone();
        let a_la_vista = !p.marco.vacio() && self.pestanas.get(self.actual).is_some_and(|t| t.ids.contains(&id));
        let toca = segundos >= c.aviso_segundos
            && match c.aviso_orden.as_str() {
                "siempre" => true,
                "sin_foco" => !self.app.foco || self.activo() != id,
                "invisible" => !self.app.foco || !a_la_vista,
                _ => false,
            };
        if !toca {
            return;
        }
        let titulo = String::from(self.paneles[i].titulo());
        let cuerpo = match codigo {
            Some(n) => format!("La orden terminó con {} a los {} s", n, segundos),
            None => format!("La orden terminó a los {} s", segundos),
        };
        self.avisar(&titulo, &cuerpo);
        if !c.aviso_programa.is_empty() {
            self.correr_suelta(&c.aviso_programa);
        }
    }

    /// Qué tan opaco va ahora el cursor, de 0 a 255.
    pub(super) fn latido_de_ahora(&mut self) -> u32 {
        if self.parpadeo_en().is_none() {
            return 255;
        }
        let op = self.op();
        let c = &op.cursor;
        let periodo = c.parpadeo.max(100);
        let fase = (ahora() - self.ultima_tecla) % periodo;
        if c.curva == "lineal" {
            return if fase < periodo / 2 { 255 } else { 0 };
        }
        let Ok(curva) = self.app.recursos.curva(&c.curva) else { return 255 };
        // Baja en la primera mitad y sube en la segunda.
        let t = (fase * 131_072 / periodo) as u32;
        let v = curva.valor(if t <= 65536 { t } else { 131_072 - t }).clamp(0, 65536);
        (255 - v * 255 / 65536) as u32
    }

    /// En cuántos milisegundos hay que volver a mirar el parpadeo.
    pub(super) fn parpadeo_en(&self) -> Option<u64> {
        let id = self.activo();
        let p = self.paneles.iter().find(|p| p.id == id)?;
        let c = &p.op.cursor;
        let quieto = ahora().saturating_sub(self.ultima_tecla);
        let late = c.parpadeo > 0
            && self.app.foco
            && p.rejilla.parpadeo() != Some(false)
            && p.rejilla.cursor().is_some()
            && (c.parpadeo_deja == 0 || quieto < c.parpadeo_deja);
        late.then(|| if c.curva == "lineal" { (c.parpadeo / 2).max(50) - quieto % (c.parpadeo / 2).max(50) } else { 40 })
    }

    /// Lo que pasa solo con el tiempo.
    pub(super) fn vencer(&mut self) {
        if let Some((id, hasta)) = self.destello
            && ahora() >= hasta
        {
            self.destello = None;
            if let Some(i) = self.indice(id) {
                self.paneles[i].vistos.clear();
            }
            self.sucia = true;
        }
        if self.latido_de_ahora() != self.latido {
            self.sucia = true;
        }
        self.vencer_puntero();
        if let Some(s) = &mut self.sonando {
            if s.puesto < s.datos.len() {
                match s.flujo.flujo().escribir(&s.datos[s.puesto..]) {
                    Ok(n) => s.puesto += n,
                    Err(_) => s.puesto = s.datos.len(),
                }
            }
            if ahora() >= s.hasta && s.puesto >= s.datos.len() {
                self.sonando = None;
            }
        }
        // Lo que escriban las órdenes sueltas se descarta.
        self.sueltos.retain(|c| (0..16).all(|_| !matches!(c.leer(), Err(e) if e != nv::Error::DebeEsperar)));
    }

    pub(super) fn en_el_editor(&mut self, texto: &str) {
        let (Some(casa), Some(a)) = (self.casa(), self.archivos()) else {
            return self.fallo("no se pudo llegar a la carpeta propia");
        };
        let ruta = format!("{}/.historial-terminal.txt", casa);
        if let Err(e) = a.escribir_archivo(&ruta, texto.as_bytes(), 0o600) {
            return self.fallo(&format!("{}: {}", ruta, e));
        }
        if let Err(e) = self.abrir_programa(&["editor", &ruta]) {
            self.fallo(&e);
        }
    }

    pub(super) fn editar_configuracion(&mut self) {
        let Some(casa) = self.casa() else { return self.fallo("no se sabe cuál es la carpeta propia") };
        let ruta = format!("{}/{}/terminal.txt", casa, entorno::configuracion::CARPETA_PERSONAL);
        if let Err(e) = self.abrir_programa(&["editor", &ruta]) {
            self.fallo(&e);
        }
    }

    pub(super) fn otra_ventana(&mut self, perfil: &str, _directorio: &str) {
        let argumentos: &[&str] = if perfil.is_empty() { &["terminal"] } else { &["terminal", "--perfil", perfil] };
        if let Err(e) = self.abrir_programa(argumentos) {
            self.fallo(&e);
        }
    }

    pub(super) fn abrir_enlace(&mut self, id: u32, destino: &str) {
        let Some(i) = self.indice(id) else { return };
        let perfil = self.paneles[i].perfil.clone();
        let orden = self.paneles[i].op.enlaces.abrir.clone();
        if let Some(resto) = destino.strip_prefix("file://") {
            let ruta = resto.find('/').map_or(resto, |k| &resto[k..]);
            if let Err(e) = self.abrir_programa(&["editor", ruta]) {
                self.paneles[i].decir(&e);
            }
        } else if !orden.is_empty() {
            let mut v = alloc::vec![String::from("linux")];
            v.extend(orden.split_whitespace().map(String::from));
            v.push(String::from(destino));
            self.pestana_nueva(&perfil, v, "");
        } else {
            match self.app.esc.copiar(destino) {
                Ok(()) => self.avisar("Dirección copiada", destino),
                Err(f) => self.paneles[i].decir(&format!("no se pudo copiar: {}", f)),
            }
        }
    }

    /// Pasa la división a una pestaña propia.
    pub(super) fn separar(&mut self, id: u32) {
        let Some(k) = self.pestanas.iter().position(|t| t.ids.contains(&id)) else { return };
        if self.pestanas[k].ids.len() < 2 {
            return;
        }
        let Some(i) = self.indice(id) else { return };
        let perfil = self.paneles[i].perfil.clone();
        let t = &mut self.pestanas[k];
        t.ids.retain(|x| *x != id);
        t.arbol = t.arbol.take().and_then(|a| a.sin(id));
        if t.activo == id {
            t.activo = t.ids.first().copied().unwrap_or(0);
        }
        self.pestana_con(&perfil, id);
    }

    /// `ventana [perfil=X] [programa…]`, `pestana [título]`, `acomodo X` y
    /// `enfocar`, un renglón cada una.
    pub(super) fn abrir_sesion(&mut self, ruta: &str) -> bool {
        let leida = self.archivos().and_then(|a| a.leer_todo(ruta).ok());
        let Some(texto) = leida.filter(|d| d.len() <= 64 << 10).and_then(|d| String::from_utf8(d).ok()) else {
            self.fallo(&format!("no se pudo leer la sesión {}", ruta));
            return false;
        };
        let perfil = self.panel().map_or_else(String::new, |p| p.perfil.clone());
        let (mut titulo, mut acomodo, mut nueva, mut enfocar) = (None, None, true, None);
        let mut abiertas = 0;
        for renglon in texto.lines().map(str::trim).filter(|r| !r.is_empty() && !r.starts_with('#')).take(256) {
            let (que, resto) = renglon.split_once(' ').unwrap_or((renglon, ""));
            match que {
                "pestana" => (titulo, acomodo, nueva) = ((!resto.is_empty()).then(|| String::from(resto)), None, true),
                "acomodo" => {
                    acomodo = Some(String::from(resto.trim()));
                    if !nueva {
                        self.poner_acomodo(resto.trim());
                    }
                }
                "ventana" => {
                    let mut palabras: Vec<String> = resto.split_whitespace().map(String::from).collect();
                    let suyo = match palabras.first().and_then(|p| p.strip_prefix("perfil=")) {
                        Some(p) => {
                            let p = String::from(p);
                            palabras.remove(0);
                            p
                        }
                        None => perfil.clone(),
                    };
                    if nueva {
                        self.pestana_nueva(&suyo, palabras, "");
                        nueva = false;
                        if let Some(t) = self.pestanas.get_mut(self.actual) {
                            t.nombre = titulo.take();
                        }
                        if let Some(a) = acomodo.take() {
                            self.poner_acomodo(&a);
                        }
                    } else {
                        self.dividir(&suyo, palabras, "", "auto");
                    }
                    abiertas += 1;
                }
                "enfocar" => enfocar = Some(self.activo()),
                _ => self.fallo(&format!("sesión: no se entiende «{}»", renglon)),
            }
        }
        if let Some(id) = enfocar
            && let Some(k) = self.pestanas.iter().position(|t| t.ids.contains(&id))
        {
            self.ir_pestana(k);
            self.activar(id);
        }
        abiertas > 0
    }

    pub(super) fn sesion_guardar(&mut self, ruta: &str) {
        let ruta = match ruta {
            "" => match self.casa() {
                Some(c) => format!("{}/terminal.sesion", c),
                None => return self.fallo("no se sabe cuál es la carpeta propia"),
            },
            r => String::from(r),
        };
        let mut s = String::new();
        for t in &self.pestanas {
            s.push_str(&format!("pestana {}\nacomodo {}\n", t.nombre.as_deref().unwrap_or(""), t.acomodo));
            for id in &t.ids {
                let Some(i) = self.indice(*id) else { continue };
                let p = &self.paneles[i];
                if p.perfil.is_empty() {
                    s.push_str("ventana\n");
                } else {
                    s.push_str(&format!("ventana perfil={}\n", p.perfil));
                }
                if *id == t.activo {
                    s.push_str("enfocar\n");
                }
            }
        }
        match self.archivos().map(|a| a.escribir_archivo(&ruta, s.as_bytes(), 0o644)) {
            Some(Ok(())) => self.fallo(&format!("sesión guardada en {}", ruta)),
            Some(Err(e)) => self.fallo(&format!("{}: {}", ruta, e)),
            None => self.fallo("no hay acceso a los archivos"),
        }
    }
}
