//! El bloqueo, la inactividad y lo que avisa `sistema`.

use alloc::format;
use alloc::string::{String, ToString};
use biblioteca as nv;
use entorno::servidor::Servidor;
use entorno::bloqueo::Aviso as AvisoDeSistema;
use nv::Error;
use teclado::Accion as AccionDeTecla;

use crate::atajos::Accion;
use crate::bloqueo;
use crate::capas::{Capa, Nivel};
use crate::cerrojo::Cerrojo;
use crate::gestor::Contenido;
use crate::lamina::{self, IDS};
use crate::widgets::expresiones::Valor;

use super::{CLAVE_BLOQUEO, Escritorio, ahora};

const CAPA_VELO: u64 = IDS + 60;
const CAPA_BLOQUEO: u64 = IDS + 100;
/// Pantallas que se cubren como mucho.
const PANTALLAS: usize = 16;

impl Escritorio {
    /// Lo que dice `sistema`: el bloqueo y las teclas de la máquina que le tocan.
    pub(super) fn oir_a_sistema(&mut self, s: &mut Servidor) {
        for _ in 0..64 {
            let Some(c) = &self.de_sistema else { return };
            let m = match c.leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => return,
                Err(_) => {
                    // Sin `sistema` no hay quien abra: la pantalla queda como esté.
                    let _ = s.puerto.cancelar_espera(CLAVE_BLOQUEO);
                    self.de_sistema = None;
                    return;
                }
            };
            match AvisoDeSistema::leer(&m.datos) {
                Ok(AvisoDeSistema::Bloqueada { persona, puntos, mensaje }) => {
                    self.anotar_bloqueo(&persona, puntos, &mensaje);
                    self.cerrojo = Some(Cerrojo { persona, puntos, mensaje });
                    self.teclado.sin_metodo(true);
                    self.cerrar_menu();
                    self.bloqueo_al_dia(ahora());
                    self.danos.todo();
                }
                Ok(AvisoDeSistema::Abierta { instante_ns }) => {
                    self.cerrojo = None;
                    self.abierta_ns = instante_ns;
                    self.teclado.sin_metodo(false);
                    self.bloqueo_al_dia(ahora());
                    self.danos.todo();
                }
                Ok(AvisoDeSistema::Accion(a)) => match teclado::Accion::leer(&a) {
                    Some(AccionDeTecla::Lanzador) if self.cerrojo.is_none() => self.ejecutar(s, Accion::Lanzador),
                    Some(AccionDeTecla::Abrir(n)) if self.cerrojo.is_none() => self.ejecutar(s, Accion::Abrir(n)),
                    _ => {}
                },
                Err(e) => nv::eprintln!("escritorio: aviso de sistema: {}", e.nombre()),
            }
        }
    }

    /// Lleva la cuenta de cómo va el desbloqueo.
    fn anotar_bloqueo(&mut self, persona: &str, puntos: u32, mensaje: &str) {
        if self.cerrojo.is_none() {
            self.paneles.estado_bloqueo = bloqueo::Estado::default();
            self.paneles.fallo_hasta = None;
        }
        let dura = self.ajustes.entero("bloqueo.duracion_fallo", 0).clamp(0, 600_000) as u64;
        let e = &mut self.paneles.estado_bloqueo;
        // Tras comprobar, volver sin letras es que no era.
        if e.comprobando && puntos == 0 {
            e.intentos = e.intentos.saturating_add(1);
            (e.comprobando, e.fallo) = (false, true);
            self.paneles.fallo_hasta = (dura > 0).then(|| ahora() + dura * 1_000_000);
        } else if puntos > 0 {
            e.fallo = false;
        }
        (e.persona, e.puntos, e.mensaje) = (persona.to_string(), puntos, mensaje.to_string());
    }

    /// Pinta, rehace o quita la pantalla de bloqueo.
    pub(super) fn bloqueo_al_dia(&mut self, momento: u64) {
        if self.cerrojo.is_none() {
            for i in 0..core::mem::take(&mut self.paneles.capas_bloqueo) {
                self.capas.quitar(CAPA_BLOQUEO + i as u64, &mut self.danos, momento);
            }
            self.paneles.pantallas_bloqueo.clear();
            self.paneles.bloqueo_pintado = None;
            self.paneles.fallo_hasta = None;
            return;
        }
        if self.paneles.fallo_hasta.is_some_and(|t| t <= momento) {
            self.paneles.fallo_hasta = None;
            self.paneles.estado_bloqueo.fallo = false;
        }
        (self.paneles.estado_bloqueo.mayus, self.paneles.estado_bloqueo.num) =
            (self.teclado.bloqueo_mayusculas(), self.teclado.bloqueo_numerico());
        let segundo = nv::tiempo::pared() / 1_000_000_000;
        let cuantas = self.gestor.vistas().clamp(1, PANTALLAS);
        let mut moviendo = false;
        for p in &mut self.paneles.pantallas_bloqueo {
            moviendo |= p.avanzar(momento);
        }
        let igual = self.paneles.bloqueo_pintado.as_ref().is_some_and(|(e, t)| *e == self.paneles.estado_bloqueo && *t == segundo);
        if igual && !moviendo && self.paneles.capas_bloqueo == cuantas {
            return;
        }
        self.paneles.bloqueo_pintado = Some((self.paneles.estado_bloqueo.clone(), segundo));
        self.paneles.pantallas_bloqueo.resize_with(cuantas, Default::default);
        let escala_c = self.escala_de_paneles();
        let activa = self.gestor.vista_activa();
        let estado = self.paneles.estado_bloqueo.clone();
        let foto = self.foto();
        let w = &self.paneles.widgets;
        let propias: alloc::vec::Vec<(String, Valor)> =
            w.variables.iter().filter_map(|v| w.valor(&v.nombre, &|n| foto.de(n)).map(|x| (v.nombre.clone(), x))).collect();
        let de = |n: &str| foto.de(n).or_else(|| propias.iter().find(|v| v.0 == n).map(|v| v.1.clone()));
        for i in 0..cuantas {
            let pantalla = self.gestor.pantalla_de(i);
            let (w, h) = (pantalla.ancho, pantalla.alto);
            let Some(mut pixeles) = lamina::lienzo_limpio(w, h) else { continue };
            self.paneles.pantallas_bloqueo[i].pintar(
                &mut pixeles,
                (w, h),
                (i, cuantas, activa),
                &self.paneles.a,
                &self.paneles.partes_bloqueo,
                &estado,
                &de,
                &mut self.recursos,
                escala_c,
                momento,
            );
            let capa = Capa {
                id: CAPA_BLOQUEO + i as u64,
                nombre: format!("bloqueo.{i}"),
                vista: i,
                nivel: Nivel::Bloqueo,
                rect: pantalla,
                contenido: Contenido { pixeles, ancho: w, alto: h, translucido: self.ajustes.si("bloqueo.ver_detras", false), ..Contenido::default() },
                opacidad: 255,
                desenfoque: self.ajustes.si("bloqueo.ver_detras", false),
                entrada: true,
            };
            self.capas.poner(capa, &mut self.danos, momento);
        }
        for i in cuantas..self.paneles.capas_bloqueo {
            self.capas.quitar(CAPA_BLOQUEO + i as u64, &mut self.danos, momento);
        }
        self.paneles.capas_bloqueo = cuantas;
    }

    // Inactividad.

    /// Se tocó el teclado, el ratón u otra cosa.
    pub(super) fn actividad(&mut self) {
        self.apagar_pantallas(false);
        if self.paneles.velo.is_some() {
            self.quitar_velo();
        }
        if self.paneles.inactividad.hay() {
            let momento = ahora();
            // Lo que se hace al volver se corre en la vuelta.
            for a in self.paneles.inactividad.actividad(momento) {
                self.paneles.al_volver(a);
            }
        }
    }

    pub(super) fn inactividad_al_dia(&mut self, s: &mut Servidor, momento: u64) {
        if !self.paneles.inactividad.hay() {
            return;
        }
        let i = &self.paneles.inactividad;
        let completa = i.por_completa && self.gestor.foco().and_then(|f| self.gestor.ventana(f)).is_some_and(|v| v.completa);
        let captura = i.por_captura && self.captada.is_some();
        let impide = self.impide_inactividad();
        for a in self.paneles.inactividad.avanzar(momento, completa || captura || impide, self.cerrojo.is_some()) {
            // Bloqueada solo se atiende lo de la pantalla y la energía.
            let de_maquina = matches!(a.as_str(), "suspender" | "apagar" | "reiniciar") || a.starts_with("bloqueo ");
            if self.cerrojo.is_none() || de_maquina {
                self.hacer(s, &a);
            }
        }
    }

    /// Negro sobre todo, hasta que se use.
    pub(super) fn poner_velo(&mut self, alfa: u32) {
        let momento = ahora();
        let cuantas = self.gestor.vistas().clamp(1, PANTALLAS);
        for i in 0..cuantas {
            let pantalla = self.gestor.pantalla_de(i);
            let (w, h) = (pantalla.ancho, pantalla.alto);
            let Some(mut pixeles) = lamina::lienzo_limpio(w, h) else { continue };
            pixeles.fill(alfa.min(255) << 24);
            let capa = Capa {
                id: CAPA_VELO + i as u64,
                nombre: format!("velo.{i}"),
                vista: i,
                nivel: Nivel::Bloqueo,
                rect: pantalla,
                contenido: Contenido { pixeles, ancho: w, alto: h, translucido: alfa < 255, ..Contenido::default() },
                opacidad: 255,
                desenfoque: false,
                entrada: false,
            };
            self.capas.poner(capa, &mut self.danos, momento);
        }
        (self.paneles.velo, self.paneles.capas_velo) = (Some(alfa), cuantas);
    }

    pub(super) fn quitar_velo(&mut self) {
        self.paneles.velo = None;
        for i in 0..core::mem::take(&mut self.paneles.capas_velo) {
            self.capas.quitar(CAPA_VELO + i as u64, &mut self.danos, ahora());
        }
    }
}
