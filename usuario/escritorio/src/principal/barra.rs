//! La barra y lo que muestra: estado, ancla, Wi-Fi y módem.

use alloc::string::String;
use biblioteca as nv;
use dibujo::Rect;
use entorno::llamar::Fallo;
use entorno::servidor::Servidor;
use nv::tiempo::FechaHora;
use crate::estilo::Parte;
use crate::paneles::{self, DatosBarra};
use crate::indicador_wifi::Novedad;

use super::{CLAVE_ESTADO, CLAVE_ANCLA, CLAVE_WIFI, CLAVE_MODEM, CADA_ESTADO_NS, Escritorio, despertar_con};

impl Escritorio {
    pub(super) fn barra_visible(&self) -> bool {
        !self.barra.rect.vacio()
    }

    pub(super) fn rehacer_barra(&mut self) {
        let medidas = self.gestor.medidas;
        let completa = if self.gestor.vistas() > 1 {
            self.gestor.completa_en(0)
        } else {
            self.gestor.foco().and_then(|f| self.gestor.ventana(f)).is_some_and(|v| v.completa)
        };
        let rect = if completa { Rect::default() } else { medidas.barra_rect() };
        let ocupados = (0..self.estilo.espacios).filter(|n| self.gestor.ocupado(*n)).fold(0u32, |a, n| a | 1 << n);
        let titulo = self.gestor.foco().and_then(|f| self.gestor.ventana(f)).map_or("", |v| v.titulo.as_str());
        let uso = self.uso.filter(|_| self.estilo.partes.contains(&Parte::Estado));
        let pared = nv::tiempo::pared();
        let hora = (self.estilo.partes.contains(&Parte::Reloj) && pared > 0).then(|| {
            let f = FechaHora::desde_ns(pared + i64::from(self.estilo.zona) * 60_000_000_000);
            (f.hora, f.minuto)
        });
        let actual = self.gestor.actual;
        if self
            .barra_de
            .as_ref()
            .is_some_and(|b| {
                (b.0, b.1, b.3, b.4, b.5, b.6, b.7) == (actual, ocupados, uso, hora, rect, self.levantado, self.wifi.senal()) && b.2 == titulo && b.8.as_deref() == self.modem.texto() && b.9 == self.bluetooth.texto()
            })
        {
            return;
        }
        let wifi = self.wifi.senal();
        let bluetooth = self.bluetooth.texto();
        let datos = DatosBarra { actual, ocupados, titulo, uso, hora, levantado: self.levantado, wifi, movil: self.modem.texto(), bluetooth: bluetooth.as_deref() };
        let nueva = paneles::armar_barra(&self.estilo, rect, &datos);
        self.barra_de = Some((actual, ocupados, String::from(titulo), uso, hora, rect, self.levantado, wifi, self.modem.texto().map(String::from), bluetooth));
        if nueva != self.barra {
            self.danos.agregar(self.barra.rect);
            self.danos.agregar(nueva.rect);
            self.barra = nueva;
        }
    }

    /// Para `ancla.aviso`: si la sesión tiene el super sudo levantado. Se
    /// pregunta sin esperar: el escritorio no se para por `ancla`.
    pub(super) fn mirar_ancla(&mut self, s: &mut Servidor, momento: u64) {
        if let Some(p) = self.ancla_pedida {
            let Some(hecho) = self.sesion.ancla.mirar_estado(&p) else { return };
            self.ancla_pedida = None;
            match hecho {
                Ok(e) => self.levantado = e.levantadas != 0,
                Err(f) => self.sin_ancla(f),
            }
            return;
        }
        if momento < self.proximo_ancla || self.barra.rect.vacio() {
            return;
        }
        self.proximo_ancla = momento + CADA_ESTADO_NS;
        let avisar = match self.avisar_ancla {
            // Sin los cambios, lo leído puede haber quedado viejo.
            Some(a) if self.cambios.is_some() => Ok(a),
            _ => self.sesion.configuracion.si("ancla.aviso"),
        };
        match avisar {
            Ok(false) => self.levantado = false,
            Ok(true) => match self.sesion.ancla.pedir_estado() {
                Ok(p) => {
                    self.ancla_pedida = Some(p);
                    despertar_con(s, self.sesion.ancla.0.canal(), CLAVE_ANCLA);
                }
                Err(f) => self.sin_ancla(f),
            },
            Err(f) => self.sin_ancla(f),
        }
    }

    pub(super) fn sin_ancla(&mut self, f: Fallo) {
        nv::eprintln!("escritorio: no se sabrá si el super sudo está levantado: {}", f);
        self.proximo_ancla = u64::MAX;
        self.levantado = false;
    }

    pub(super) fn pedir_estado(&mut self, s: &mut Servidor, momento: u64) {
        let hecho = if let Some(p) = self.estado_pedido {
            let Some(hecho) = self.sesion.sistema.mirar_estado(&p) else { return };
            self.estado_pedido = None;
            hecho
        } else {
            if momento < self.proximo_estado || self.barra.rect.vacio() || !self.estilo.partes.contains(&Parte::Estado) {
                return;
            }
            self.proximo_estado = momento + CADA_ESTADO_NS;
            match self.sesion.sistema.pedir_estado() {
                Ok(p) => {
                    self.estado_pedido = Some(p);
                    despertar_con(s, self.sesion.sistema.0.canal(), CLAVE_ESTADO);
                    return;
                }
                Err(f) => Err(f),
            }
        };
        match hecho {
            Ok(e) => {
                let usada = e.memoria_total.saturating_sub(e.memoria_libre);
                let memoria = (usada.saturating_mul(100) / e.memoria_total.max(1)) as u32;
                self.uso = Some((memoria, (e.uso_milesimas / 10).min(100)));
            }
            Err(f) => {
                nv::eprintln!("escritorio: ESTADO: {}", f);
                self.uso = None;
                self.proximo_estado = u64::MAX;
            }
        }
    }

    pub(super) fn mirar_wifi(&mut self, s: &mut Servidor, momento: u64) {
        if self.barra.rect.vacio() {
            return;
        }
        match self.wifi.mirar(&self.sesion, momento) {
            Novedad::Nada => {}
            Novedad::Esperar => {
                if let Some(c) = self.wifi.canal() {
                    despertar_con(s, c, CLAVE_WIFI);
                }
            }
            Novedad::Avisar(texto) => self.aviso("Wi-Fi", &texto),
        }
    }

    pub(super) fn mirar_modem(&mut self, s: &mut Servidor, momento: u64) {
        if self.barra.rect.vacio() {
            return;
        }
        match self.modem.mirar(&self.sesion, momento) {
            Novedad::Nada => {}
            Novedad::Esperar => {
                if let Some(c) = self.modem.canal() {
                    despertar_con(s, c, CLAVE_MODEM);
                }
            }
            Novedad::Avisar(texto) => self.aviso("Datos móviles", &texto),
        }
    }
}
