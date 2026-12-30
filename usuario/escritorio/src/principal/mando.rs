//! Lo que las ventanas llevan de una vuelta a otra: atajos a medias, gestos, adornos,
//! lo cambiado al vuelo y quien oye los sucesos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use biblioteca as nv;
use dibujo::Rect;
use entorno::ajustes::Ajustes;
use entorno::servidor::Servidor;
use entorno::terminal::Tecla;
use entorno::ventanas::{Suceso, SucesoDelEscritorio, cambio};
use entrada::red::Evento;
use nv::Error;
use nv::canal::Buzon;
use nv::interfaz::senales;
use crate::adornos::Adornos;
use crate::atajos::{Accion, Atajos, Mano, accion};
use crate::control::Foto;
use crate::cursor::Forma;
use crate::estilo::Estilo;
use crate::gestor::lado;
use crate::gestos::{Gestos, Paso};
use crate::grupos::BordesDeGrupo;
use crate::reglas::{AspectoDeVentana, Despierta, Estreno, ignorar};

use super::{CLAVE_GESTOS, CLAVE_SUSCRITOS, Escritorio, Gesto, ahora};

/// Lo que se le pone a la primera ventana que abra un programa.
pub(super) struct PorEstrenar {
    pub programa: u32,
    pub estreno: Estreno,
    pub propias: AspectoDeVentana,
    pub vence: u64,
}

/// Lo que le toca a la ventana que ese programa va a abrir, una sola vez.
pub(super) fn estreno_de(lista: &mut Vec<PorEstrenar>, programa: u32) -> (Option<Estreno>, AspectoDeVentana) {
    match lista.iter().position(|p| p.programa == programa) {
        Some(i) => {
            let p = lista.remove(i);
            (Some(p.estreno), p.propias)
        }
        None => (None, AspectoDeVentana::default()),
    }
}

/// Quien oye lo que pasa, y qué quiere oír (nada: todo).
pub(super) struct Suscrito {
    pub buzon: Buzon,
    pub cuales: Vec<String>,
}

#[derive(Default)]
pub(super) struct Mando {
    pub mano: Mano,
    /// Códigos de las teclas apretadas.
    pub apretadas: Vec<u16>,
    /// Superior, ctrl, alt y mayus.
    pub modificadores: [bool; 4],
    /// La tecla o el botón cuyo atajo se está cumpliendo.
    pub tecla: Option<Tecla>,
    pub de_raton: Option<u16>,
    /// La tecla o el botón que, al soltarse, termina de mover o estirar.
    pub arrastre_de_tecla: Option<u16>,
    /// El teclado y el ratón que se usaron, y los nombres que ya se saben.
    pub aparato: u32,
    pub raton: u32,
    pub por_aparato: bool,
    pub aparatos: Vec<(u32, String)>,
    /// Ventanas que pidieron los atajos para ellas.
    pub atajos_pedidos: Vec<u32>,
    /// Las que tienen pedida la pantalla completa, para `completa_como_pida`.
    pub completas_pedidas: Vec<u32>,
    /// El clic que sigue termina el programa que toque.
    pub matando: bool,
    /// Lo que se movió el ratón desde que cambió el foco.
    pub recorrido: i32,
    pub ultima_bajo: Option<u32>,
    pub capa_apretada: Option<u64>,
    pub sobre_capa: Option<u64>,
    pub botones_tragados: u32,
    /// La ventana y la hora del último clic en un título.
    pub ultimo_clic: (u32, u64),
    /// La pestaña que, si se arrastra, sale de su grupo.
    pub saca_pestana: Option<u32>,
    pub con_proporcion: bool,
    pub rueda_desde: u64,
    pub rueda_tragada: bool,

    pub clics_del_fondo: [Option<Accion>; 4],
    pub super_arrastra: bool,
    pub super_rueda: bool,
    pub espera_de_rueda: u64,
    pub raton_enciende: bool,

    pub adornos: Option<Adornos>,
    pub gestos: Option<Gestos>,
    pub de_gestos: Option<entrada::Sucesos>,
    /// Claves cambiadas al vuelo: valen hasta `recargar`.
    pub al_vuelo: Vec<(String, String)>,
    pub por_estrenar: Vec<PorEstrenar>,

    pub suscritos: Vec<Suscrito>,
    pub foto: Option<Foto>,
    /// Sucesos que no salen de comparar.
    pub sueltos: Vec<SucesoDelEscritorio>,
    /// Lo contestado a cada conexión, que se manda por partes.
    pub respuestas: Vec<(u64, String)>,
    pub configuraciones: u64,

    bloqueada: bool,
    modo_dicho: String,
    /// El espacio que se vio la vuelta anterior.
    espacio_visto: usize,
    ids: Vec<u32>,
}

/// Nombres de antes que todavía lee `Estilo`.
const DE_ANTES: [(&str, &str); 16] = [
    ("ventanas.acomodo", "escritorio.acomodo"),
    ("ventanas.separacion", "escritorio.separacion"),
    ("ventanas.margen", "escritorio.margen"),
    ("titulo.visible", "escritorio.barra_de_titulo"),
    ("animaciones.activas", "escritorio.animaciones"),
    ("animaciones.ms", "escritorio.animacion_ms"),
    ("barra.principal.lado", "escritorio.barra"),
    ("barra.principal.grosor", "escritorio.barra_alto"),
    ("barra.principal.partes", "escritorio.barra_partes"),
    ("modulo.espacios.cuantos", "escritorio.espacios"),
    ("borde.grosor", "escritorio.borde"),
    ("borde.radio", "escritorio.radio"),
    ("opacidad.activa", "escritorio.opacidad_activa"),
    ("opacidad.inactiva", "escritorio.opacidad_inactiva"),
    ("sombra.poner", "escritorio.sombra"),
    ("desenfoque.poner", "escritorio.desenfoque"),
];

impl Escritorio {
    /// Pone lo cambiado al vuelo sobre lo que dice la configuración.
    pub(super) fn con_lo_al_vuelo(&self, mut ajustes: Ajustes, estilo: Estilo, mut atajos: Atajos) -> (Ajustes, Estilo, Atajos) {
        if self.mando.al_vuelo.is_empty() {
            return (ajustes, estilo, atajos);
        }
        for (clave, valor) in &self.mando.al_vuelo {
            ajustes.sustituir(clave, valor);
            // Un objeto que no está en los archivos también cuenta.
            let e = configuracion::esquema::partir(clave.rsplit_once('.').map_or("", |x| x.0));
            if !e.objeto.is_empty() && !ajustes.objetos(e.tipo).contains(&e.objeto) {
                let mut todos = ajustes.objetos(e.tipo).join(",");
                if !todos.is_empty() {
                    todos.push(',');
                }
                todos.push_str(e.objeto);
                ajustes.sustituir(&format!("objetos.{}", e.tipo), &todos);
            }
            for (a, b) in DE_ANTES {
                if clave == a {
                    ajustes.sustituir(b, valor);
                } else if clave == b {
                    ajustes.sustituir(a, valor);
                }
            }
            if let Some(c) = clave.strip_prefix("atajos.") {
                let (nuevos, _) = Atajos::de([(c, valor.as_str())].into_iter());
                if let Some(c) = crate::atajos::combinacion(c) {
                    atajos.0.retain(|x| x.teclas != [c]);
                }
                atajos.0.extend(nuevos.0);
            }
        }
        let estilo = Estilo::de(|k| ajustes.texto(k));
        (ajustes, estilo, atajos)
    }

    /// Vuelve a leerlo todo y lo aplica.
    pub(super) fn rehacer(&mut self, s: &mut Servidor) {
        self.consolas.iter_mut().for_each(|c| c.1.por_vestir = true);
        self.aplicar_configuracion();
        self.configurar_barras();
        self.paneles_vestir();
        self.configurar_mando(s);
    }

    /// Lo de las ventanas que sale de la configuración ya aplicada.
    pub(super) fn configurar_mando(&mut self, s: &mut Servidor) {
        let mut problemas = self.atajos.completar(&self.ajustes);
        let a = &self.ajustes;
        let mut pintura = |clave: &str| {
            let v = a.texto(clave).filter(|v| !v.is_empty())?;
            let mut suelta = AspectoDeVentana::default();
            match suelta.poner("borde_activo", v, &mut self.recursos) {
                Ok(_) => suelta.borde_activo,
                Err(e) => {
                    problemas.push(format!("{}: {}", clave, e));
                    None
                }
            }
        };
        self.gestor.bordes = BordesDeGrupo {
            grupo: [pintura("grupos.borde_activo"), pintura("grupos.borde_inactivo")],
            bloqueado: [pintura("grupos.borde_bloqueado_activo"), pintura("grupos.borde_bloqueado_inactivo")],
        };
        let mut hace = |clave: &str, fabrica: &str| match a.texto(clave).unwrap_or(fabrica).trim() {
            "" | "nada" => None,
            t => accion(t).map_err(|e| problemas.push(format!("{}: {}", clave, e))).ok(),
        };
        let m = &mut self.mando;
        m.clics_del_fondo = [
            hace("ventanas.clic_en_el_fondo", ""),
            hace("ventanas.clic_derecho_en_el_fondo", "lanzador"),
            hace("ventanas.clic_medio_en_el_fondo", ""),
            None,
        ];
        m.super_arrastra = a.si("ventanas.super_arrastra", true);
        m.super_rueda = a.si("ventanas.super_rueda", true);
        m.espera_de_rueda = a.entero("ventanas.espera_de_la_rueda", 0).clamp(0, 5000) as u64 * 1_000_000;
        m.raton_enciende = a.si("ventanas.raton_enciende", true);
        m.por_aparato = self.atajos.0.iter().any(|x| x.dispositivo.is_some());
        m.configuraciones += 1;
        m.adornos = Some(Adornos::leer(a, &self.estilo, &self.gestor, &mut self.recursos, m.configuraciones, &mut problemas));
        // Un modo que ya no tiene atajos dejaría el teclado sin ninguno.
        let modo = m.mano.modo();
        if !modo.is_empty() && !self.atajos.0.iter().any(|x| x.modo == modo) {
            m.mano.poner_modo("");
        }
        let suelto = m.gestos.as_mut().and_then(Gestos::olvidar);
        m.gestos = Some(Gestos::leer(a, &mut problemas)).filter(Gestos::hay);
        self.oir_gestos(s);
        if let Some(p) = suelto {
            self.dar_paso(s, p);
        }
        self.gestor.revisar_reglas(ahora());
        for p in problemas {
            self.aviso("Configuración", &p);
        }
        self.danos.todo();
    }

    /// Pide los gestos a `entrada`, o deja de oírlos si no hay ninguno puesto.
    fn oir_gestos(&mut self, s: &mut Servidor) {
        if self.mando.gestos.is_none() {
            if self.mando.de_gestos.take().is_some() {
                let _ = s.puerto.cancelar_espera(CLAVE_GESTOS);
            }
            return;
        }
        // `usb` no conoce los gestos: hace falta `entrada`.
        if self.mando.de_gestos.is_some() || self.reserva.is_none() {
            return;
        }
        let pedidos = self.usb.conectar_canal().and_then(|c| entrada::Cliente::nuevo(c).sucesos(entrada::mascara::GESTOS)).and_then(|g| {
            s.observar(g.canal(), CLAVE_GESTOS, senales::LEGIBLE | senales::PAR_CERRADO)?;
            Ok(g)
        });
        match pedidos {
            Ok(g) => self.mando.de_gestos = Some(g),
            Err(e) => self.aviso("Gestos", &format!("no llegarán los del panel táctil: {}", e.nombre())),
        }
    }

    pub(super) fn atender_gestos(&mut self, s: &mut Servidor) {
        for _ in 0..256 {
            let Some(g) = &self.mando.de_gestos else { return };
            let m = match g.canal().leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    let _ = s.puerto.cancelar_espera(CLAVE_GESTOS);
                    self.mando.de_gestos = None;
                    let suelto = self.mando.gestos.as_mut().and_then(Gestos::olvidar);
                    if let Some(p) = suelto {
                        self.dar_paso(s, p);
                    }
                    return;
                }
            };
            let Ok(e) = usb::leer::<Evento>(&m.datos) else { continue };
            if self.cerrojo.is_some() {
                continue;
            }
            let pedidos = self.atajos_de_la_ventana();
            let mods = self.mando.modificadores;
            let paso = self.mando.gestos.as_mut().and_then(|g| g.mover(&e, mods, pedidos, ahora()));
            if let Some(p) = paso {
                self.dar_paso(s, p);
            }
        }
    }

    /// La ventana con el foco se queda con los atajos.
    pub(super) fn atajos_de_la_ventana(&self) -> bool {
        let Some(f) = self.gestor.foco() else { return false };
        let suyos = self.gestor.ventana(f).and_then(|v| v.aspecto.atajos_suyos);
        suyos.unwrap_or_else(|| self.mando.atajos_pedidos.contains(&f))
    }

    fn dar_paso(&mut self, s: &mut Servidor, p: Paso) {
        let momento = ahora();
        let foco = self.gestor.foco();
        let ajustes = self.mando.gestos.as_ref().map_or((500, true, false, true), |g| (g.parte, g.crear, g.sin_tope, g.encajar));
        let (parte, crear, sin_tope, encajar) = ajustes;
        match p {
            Paso::Espacios(partes) => {
                let ancho = self.gestor.pantalla_de(self.gestor.vista_activa()).ancho;
                self.gestor.deslizar((i64::from(partes) * i64::from(ancho) / 65536) as i32, crear, sin_tope);
            }
            Paso::SoltarEspacios(deprisa) => drop(self.gestor.soltar_desliz(parte, deprisa, momento)),
            Paso::Columnas(puntos) => drop(self.gestor.correr_cinta(puntos, momento)),
            Paso::SoltarColumnas => self.gestor.soltar_cinta(encajar, momento),
            Paso::Mover(dx, dy) => {
                let Some(v) = foco.and_then(|f| self.gestor.ventana(f)).filter(|v| !v.completa) else { return };
                let (id, m) = (v.id, v.marco);
                self.gestor.arrastrar(id, Rect::nuevo(m.x + dx, m.y + dy, m.ancho, m.alto), momento);
            }
            Paso::Estirar(dx, dy) => {
                let Some(f) = foco else { return };
                self.gestor.redimensionar(f, lado::DERECHA | lado::ABAJO, dx, dy, momento);
            }
            Paso::Soltar => {
                let Some(m) = foco.and_then(|f| self.gestor.ventana(f)).map(|v| v.marco) else { return };
                self.gestor.soltar(m.x + m.ancho / 2, m.y + m.alto / 2, momento);
            }
            Paso::Acercar(milesimas) => {
                let palabras = [String::from("zoom"), String::from("factor"), format!("{}", milesimas / 10)];
                self.accion_de_efectos(s, &palabras);
            }
            Paso::Accion(a) => self.ejecutar(s, a),
        }
        self.danos.todo();
    }

    /// El nombre de un teclado o un ratón, la primera vez que se usa.
    pub(super) fn nombrar_aparato(&mut self, id: u32) {
        if self.mando.aparatos.iter().any(|a| a.0 == id) {
            return;
        }
        let de = |c: &usb::Cliente| {
            let lista = c.listar().ok()?.0;
            lista.iter().find(|e| e.id == id).map(|e| String::from(e.producto_texto()))
        };
        let nombre = de(&self.usb).or_else(|| self.reserva.as_ref().and_then(de)).unwrap_or_default();
        if self.mando.aparatos.len() >= 32 {
            self.mando.aparatos.remove(0);
        }
        self.mando.aparatos.push((id, nombre));
    }

    /// Al bloquear o al abrir se suelta lo de a medias. Va justo después de oír a
    /// `sistema`: ningún atajo empezado antes corre con la pantalla bloqueada.
    pub(super) fn mirar_bloqueo(&mut self, s: &mut Servidor) {
        let bloqueada = self.cerrojo.is_some();
        if bloqueada == self.mando.bloqueada {
            return;
        }
        self.mando.bloqueada = bloqueada;
        self.mando.mano.olvidar();
        self.mando.mano.poner_modo("");
        self.mando.apretadas.clear();
        self.mando.matando = false;
        self.mando.capa_apretada = None;
        self.mando.respuestas.clear();
        // Los espacios a medio correr vuelven a su sitio.
        let suelto = self.mando.gestos.as_mut().and_then(Gestos::olvidar);
        if let Some(p) = suelto {
            self.dar_paso(s, p);
        }
        self.terminar_gesto();
        self.gesto = Gesto::Nada;
    }

    /// Lo de cada vuelta: lo que venció, las reglas que dependen del estado, el modo y
    /// el puntero que sigue al foco.
    pub(super) fn mando_al_dia(&mut self, s: &mut Servidor) {
        let momento = ahora();
        if self.mando.mano.plazo().is_some_and(|t| t <= momento) {
            for a in self.mando.mano.vencer(momento) {
                self.ejecutar(s, a);
            }
        }
        self.atender_gestos(s);
        self.mando.por_estrenar.retain(|p| p.vence > momento);
        self.nombrar_pantallas();
        if self.gestor.revisar_reglas(momento) {
            self.danos.todo();
        }
        if self.mando.mano.modo() != self.mando.modo_dicho {
            self.mando.modo_dicho = String::from(self.mando.mano.modo());
            if self.barra_con_modo() {
                let palabras = ["modulo", "poner", "modo", &self.mando.modo_dicho].map(String::from);
                self.accion_de_barra(s, &palabras);
            }
        }
        let actual = self.gestor.actual;
        if actual != self.mando.espacio_visto && self.cerrojo.is_none() {
            let texto = self.gestor.si_vacio(actual).map(String::from);
            if let Some(t) = texto {
                match accion(&t).or_else(|_| accion(&format!("ejecutar {}", t))) {
                    Ok(a) => self.ejecutar(s, a),
                    Err(e) => self.aviso("Espacio", &e),
                }
            }
        }
        // Lo que esa acción cambie no vuelve a disparar otra.
        self.mando.espacio_visto = self.gestor.actual;
        self.dar_sucesos();
    }

    /// Si alguna barra lleva el módulo que enseña el modo.
    fn barra_con_modo(&self) -> bool {
        let a = &self.ajustes;
        let lo_lleva = |lista: Option<&str>| lista.is_some_and(|l| l.split(',').any(|m| m.trim() == "modo"));
        let en_grupo = |m: &str| lo_lleva(a.objeto("modulo", m.trim(), "").texto("modulos"));
        core::iter::once("principal").chain(a.objetos("barra")).any(|b| {
            let o = a.objeto("barra", b, "");
            let zonas = ["inicio", "centro", "fin"];
            o.si("activa", true)
                && o.texto("lado") != Some("no")
                && zonas.iter().any(|z| lo_lleva(o.texto(z)) || o.texto(z).is_some_and(|l| l.split(',').any(en_grupo)))
        })
    }

    /// Cuándo hay que despertar por algo de los atajos.
    pub(super) fn plazo_de_mando(&self) -> Option<u64> {
        self.mando.mano.plazo()
    }

    fn nombrar_pantallas(&mut self) {
        let extras = &self.pantalla.extras;
        let principal = self.estilo.pantallas.principal.as_deref().unwrap_or("principal");
        let igual = self.gestor.nombre_de_pantalla(0) == principal
            && (1..self.gestor.vistas()).all(|i| extras.get(i - 1).is_none_or(|e| self.gestor.nombre_de_pantalla(i) == e.nombre));
        if igual {
            return;
        }
        let mut nombres = alloc::vec![String::from(principal)];
        nombres.extend(extras.iter().map(|e| e.nombre.clone()));
        self.gestor.nombrar_pantallas(&nombres);
    }

    /// Tras una acción de teclado que cambió el foco, el puntero va con él si así se
    /// quiere.
    pub(super) fn puntero_tras_el_foco(&mut self, s: &mut Servidor, antes: (usize, usize, Option<u32>)) {
        let c = &self.gestor.conducta;
        let foco = self.gestor.foco();
        let por_espacio = c.puntero_al_cambiar_espacio && antes.0 != self.gestor.actual;
        let por_pantalla = c.puntero_al_cambiar_pantalla && antes.1 != self.gestor.vista_activa();
        let por_foco = c.llevar_puntero && antes.2 != foco && foco.is_some();
        if !(por_espacio || por_pantalla || por_foco) {
            return;
        }
        let a_su_sitio = c.puntero_a_su_sitio;
        let a = match foco.and_then(|f| self.gestor.ventana(f)) {
            Some(v) => {
                let m = v.marco;
                let suyo = v.puntero.filter(|_| a_su_sitio).map(|(x, y)| (m.x + x, m.y + y)).filter(|(x, y)| m.contiene(*x, *y));
                suyo.unwrap_or((m.x + m.ancho / 2, m.y + m.alto / 2))
            }
            None => {
                let r = self.gestor.libre_de(self.gestor.vista_activa());
                (r.x + r.ancho / 2, r.y + r.alto / 2)
            }
        };
        self.poner_puntero_en(s, a);
    }

    pub(super) fn poner_puntero_en(&mut self, s: &mut Servidor, a: (i32, i32)) {
        self.puntero = a;
        self.resto = (0, 0);
        self.ajustar_puntero();
        self.movido(s);
    }

    /// Vuelve a pintar los títulos y las pestañas que cambiaron.
    pub(super) fn adornos_al_dia(&mut self) {
        if self.animando {
            // Se pintan a lo ancho que se va a ver.
            self.gestor.animar(ahora());
        }
        let Some(adornos) = &self.mando.adornos else { return };
        let foco = self.gestor.foco();
        let mut ids = core::mem::take(&mut self.mando.ids);
        ids.clear();
        ids.extend(self.gestor.ventanas().map(|v| v.id));
        for id in &ids {
            if !self.gestor.a_la_vista(*id) {
                continue;
            }
            let Some(v) = self.gestor.ventana_mut(*id) else { continue };
            let (mut adorno, mut de) = (core::mem::take(&mut v.adorno), v.adorno_de);
            let Some(v) = self.gestor.ventana(*id) else { continue };
            let visto = v.visto;
            let cambio = adornos.poner(&self.gestor, v, foco, &mut self.recursos, &mut adorno, &mut de);
            if let Some(v) = self.gestor.ventana_mut(*id) {
                (v.adorno, v.adorno_de) = (adorno, de);
            }
            if cambio {
                self.danos.agregar(visto);
            }
        }
        self.mando.ids = ids;
    }

    /// Un programa pide un cambio para una suya; las reglas pueden no hacerle caso.
    pub(super) fn pedir_cambio(&mut self, ventana: u32, que: u32) {
        let momento = ahora();
        let Some(v) = self.gestor.ventana(ventana) else { return };
        if matches!(que, cambio::COMPLETA | cambio::NO_COMPLETA) {
            self.mando.completas_pedidas.retain(|x| *x != ventana);
            if que == cambio::COMPLETA {
                self.mando.completas_pedidas.push(ventana);
            }
        }
        let (completa, ignora) = (v.completa, |bit| v.aspecto.ignora(bit));
        match que {
            cambio::COMPLETA if !completa && !ignora(ignorar::COMPLETA) => self.gestor.alternar_completa(ventana, momento),
            cambio::NO_COMPLETA if completa && !ignora(ignorar::COMPLETA) => self.gestor.alternar_completa(ventana, momento),
            cambio::MINIMIZAR if !ignora(ignorar::MINIMIZAR) => self.gestor.minimizar(ventana, momento),
            cambio::ENFOCAR if !ignora(ignorar::ENFOCAR) => self.gestor.pedir_foco(ventana, momento),
            _ => return,
        }
        self.danos.todo();
    }

    /// Alguna ventana no deja que la máquina se dé por quieta.
    pub(super) fn impide_inactividad(&self) -> bool {
        let foco = self.gestor.foco();
        self.gestor.ventanas().any(|v| match v.aspecto.despierta {
            Some(Despierta::Siempre) => true,
            Some(Despierta::ConFoco) => foco == Some(v.id),
            Some(Despierta::Completa) => v.completa && self.gestor.a_la_vista(v.id),
            _ => false,
        })
    }

    /// Termina el programa de una ventana sin preguntarle.
    pub(super) fn matar(&mut self, id: u32) {
        self.mando.sueltos.push(crate::control::suceso("ventana_matada", &[("ventana", &format!("{}", id))]));
        self.quitar_ventana(id, true);
    }

    /// Aprieta o suelta una combinación en una ventana.
    pub(super) fn mandar_tecla(&mut self, a: u32, texto: &str, presionada: bool) -> bool {
        let Some(c) = crate::atajos::combinacion(texto).filter(|c| c.codigo < crate::atajos::especial::BOTON) else {
            self.aviso("Acción", &format!("«{}» no es una combinación de teclas", texto));
            return false;
        };
        let letra = match c.codigo {
            0x04..=0x1d => Some(char::from(b'a' + (c.codigo - 4) as u8)),
            0x1e..=0x26 => Some(char::from(b'1' + (c.codigo - 0x1e) as u8)),
            0x27 => Some('0'),
            0x2c => Some(' '),
            _ => None,
        };
        let t = Tecla {
            codigo: c.codigo,
            caracter: letra.map(|l| if c.mayus { l.to_ascii_uppercase() } else { l }),
            ctrl: c.ctrl,
            alt: c.alt,
            mayus: c.mayus,
            superior: c.superior,
            presionada,
        };
        self.enviar(a, Suceso::Tecla(t));
        true
    }

    /// Mientras se elige cuál terminar, el puntero lo dice.
    pub(super) fn elegir_y_matar(&mut self) {
        self.mando.matando = true;
        self.poner_forma(Forma::Cruz, false);
    }

    /// Manda lo que quedó pendiente a quien oye los sucesos.
    pub(super) fn vaciar_suscritos(&mut self, s: &mut Servidor) {
        self.mando.suscritos.retain_mut(|x| x.buzon.vaciar().is_ok());
        nv::canal::vaciar_buzones(&s.puerto, CLAVE_SUSCRITOS, self.mando.suscritos.iter_mut().map(|x| &mut x.buzon));
    }
}
