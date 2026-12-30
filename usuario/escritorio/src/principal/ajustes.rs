//! Leer y aplicar la configuración, reajustar, las demás pantallas y el matiz.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dibujo::Rect;
use entorno::ajustes::Ajustes;
use entorno::ventanas::Suceso;
use entorno::Sesion;
use crate::atajos::Atajos;
use crate::compositor::Compositor;
use crate::dano::Danos;
use crate::estilo::Estilo;
use crate::conducta::Conducta;
use crate::animaciones::Animaciones;
use crate::gestor::Medidas;
use crate::reglas::Reglas;

use super::{Gesto, Escritorio, ahora};

impl Escritorio {
    /// Lee la configuración; si no se puede, valores de fábrica y se dice.
    pub(super) fn leer_configuracion(sesion: &Sesion) -> (Ajustes, Estilo, Atajos, Vec<String>, Option<bool>) {
        match sesion.configuracion.todo() {
            Ok(pares) => {
                let estilo = Estilo::de(|clave| pares.iter().find(|p| p.0 == clave).map(|p| p.1.as_str()));
                let mut hay = pares.iter().filter_map(|p| p.0.strip_prefix("atajos.").map(|k| (k, p.1.as_str()))).peekable();
                let (atajos, problemas) =
                    if hay.peek().is_none() { (Atajos::fabrica(), Vec::new()) } else { Atajos::de(hay) };
                let mut atajos = atajos;
                atajos.1 = estilo.distribucion == "ingles";
                let avisar = pares.iter().find(|p| p.0 == "ancla.aviso").map(|p| p.1 == "si");
                (Ajustes::de(pares), estilo, atajos, problemas, avisar)
            }
            Err(f) => {
                let problema = format!("la configuración no está disponible; valores de fábrica: {}", f);
                (Ajustes::de(Vec::new()), Estilo::fabrica(), Atajos::fabrica(), alloc::vec![problema], None)
            }
        }
    }

    pub(super) fn aplicar_configuracion(&mut self) {
        let (ajustes, estilo, atajos, mut problemas, avisar) = Self::leer_configuracion(&self.sesion);
        let (ajustes, estilo, atajos) = self.con_lo_al_vuelo(ajustes, estilo, atajos);
        self.avisar_ancla = avisar;
        self.recursos.cargar(&ajustes);
        problemas.extend(self.recursos.problemas());
        self.ajustes = ajustes;
        for p in problemas {
            self.aviso("Configuración", &p);
        }
        self.atajos = atajos;
        let antes = core::mem::replace(&mut self.estilo, estilo);
        if antes.teclado != self.estilo.teclado {
            self.teclado.configurar(self.estilo.teclado.clone());
        }
        if antes.modo != self.estilo.modo || antes.pantallas != self.estilo.pantallas {
            match self.pantalla.cambiar_modo(&self.estilo) {
                Ok(true) => self.reajustar(),
                Ok(false) => {}
                Err(e) => self.aviso("Pantalla", &e),
            }
            self.revisar_otras(true);
        }
        self.compositor.vestir(&self.estilo);
        for e in &mut self.pantalla.extras {
            e.compositor.vestir(&self.estilo);
        }
        let (ancho, alto) = self.pantalla.tamano();
        self.gestor.medir(Medidas::de(&self.estilo, ancho, alto), ahora());
        self.configurar_ventanas();
        self.vestir_puntero();
        self.matizar();
        self.menu = None;
        let ventanas: Vec<u32> = self.enlaces.iter().map(|e| e.ventana).collect();
        for v in ventanas {
            self.enviar(v, Suceso::Tema);
        }
        self.repintar_consolas();
        self.danos.todo();
        self.decir_configuracion();
    }

    /// Lo de las ventanas y los efectos que sale de la configuración ya leída.
    pub(super) fn configurar_ventanas(&mut self) {
        let conducta = Conducta::de(&self.ajustes, &self.gestor.medidas);
        let (animaciones, mut problemas) = Animaciones::leer(&self.ajustes, &mut self.recursos);
        let (reglas, de_reglas) = Reglas::leer(&self.ajustes, &mut self.recursos);
        problemas.extend(de_reglas);
        self.gestor.configurar(conducta, animaciones, reglas, ahora());
        self.configurar_efectos();
        for p in problemas {
            self.aviso("Configuración", &p);
        }
    }

    /// La pantalla mide otra cosa: se rehace lo que depende de eso.
    pub(super) fn reajustar(&mut self) {
        let (ancho, alto) = self.pantalla.tamano();
        match Compositor::nuevo(ancho, alto, &self.estilo) {
            Some(c) => self.compositor = c,
            None => {
                self.fin = Some(Some(format!("no hay memoria para componer {}×{}", ancho, alto)));
                return;
            }
        }
        self.danos.principal = Danos::nuevos(ancho, alto);
        self.danos.todo();
        self.gestor.medir(Medidas::de(&self.estilo, ancho, alto), ahora());
        self.repintar_fondos();
        self.ajustar_puntero();
        self.menu = None;
        self.gesto = Gesto::Nada;
    }

    /// Las demás pantallas: cuáles hay y dónde está cada una. Va después de todo cambio
    /// de la principal.
    pub(super) fn revisar_otras(&mut self, de_nuevo: bool) {
        // Hasta el primer cuadro no se sabe qué monitor queda para la principal.
        self.por_revisar = !self.pantalla.fijado();
        if self.por_revisar {
            return;
        }
        let lugares = self.pantalla.revisar_otras(&self.estilo, de_nuevo);
        let rects: Vec<Rect> = lugares.iter().map(|l| l.1).collect();
        let solo = rects.is_empty() && self.danos.otras.is_empty();
        if !solo {
            self.gestor.poner_otras(&lugares, ahora());
        }
        // Las reglas y los fondos las conocen por su conector.
        let mut nombres = alloc::vec![self.pantalla.nombre.clone()];
        nombres.extend(self.pantalla.extras.iter().map(|e| e.nombre.clone()));
        if nombres[0].is_empty() {
            nombres[0] = String::from("principal");
        }
        self.gestor.nombrar_pantallas(&nombres);
        if solo {
            return;
        }
        self.danos.poner_otras(&rects);
        self.pantalla.extras.iter_mut().for_each(|e| e.repintar());
        // Lo que se dibujaba en una que se fue no puede quedar fuera de la vista.
        self.puntero_dibujado = Rect::default();
        self.gesto = Gesto::Nada;
        self.menu = None;
        self.repintar_fondos();
        self.ajustar_puntero();
        self.danos.todo();
    }

    /// Dónde está cada pantalla, la principal primero.
    pub(super) fn lugares(&self) -> Vec<Rect> {
        (0..self.gestor.vistas()).map(|i| self.gestor.pantalla_de(i)).collect()
    }

    /// Pone el brillo, la gama y la temperatura en todas.
    pub(super) fn matizar(&mut self) {
        let matiz = self.efectos.matiz(&self.estilo);
        if self.pantalla.matizar(matiz) {
            self.danos.principal.todo();
        }
        for (e, (_, danos)) in self.pantalla.extras.iter_mut().zip(&mut self.danos.otras) {
            if e.matizar(matiz) {
                danos.todo();
            }
        }
    }
}
