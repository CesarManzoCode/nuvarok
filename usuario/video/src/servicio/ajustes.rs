//! Lo fijado de la energía de las gráficas (ventilador, consumo y relojes): se
//! pone en todas las que lo admitan y otra vez al arrancar una, al despertar y
//! tras un reinicio. Solo lo cambia una conexión con mando: la de `sistema`,
//! que lo toma de la configuración protegida.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Error;
use controlador::Fallo as DelModulo;
use controlador::familias::video::{Reloj, Ventilacion};

use super::Servicio;
use super::peticiones::Fallo;
use crate::protocolo::varias::AjustesGrafica;

impl Servicio {
    pub(super) fn exigir_mando(&self, clave: u64) -> Result<(), Fallo> {
        match self.conexiones.iter().find(|c| c.clave == clave) {
            Some(c) if c.mando => Ok(()),
            _ => Err(Fallo::nuevo(
                Error::SinDerechos,
                String::from("esto es del sistema: la energía de las gráficas se fija en la configuración (grafica.*)"),
            )),
        }
    }

    /// Cambia lo fijado; devuelve lo que alguna gráfica no pudo.
    pub fn ajustar_graficas(&mut self, clave: u64, palabras: &[u32]) -> Result<Vec<String>, Fallo> {
        self.exigir_mando(clave)?;
        let nuevo = AjustesGrafica::de_palabras(palabras).ok_or_else(|| Fallo::argumento(String::from("los ajustes vienen mal armados")))?;
        let antes = core::mem::replace(&mut self.ajustes, nuevo);
        let mut problemas = Vec::new();
        for id in self.en_marcha() {
            problemas.extend(self.poner_ajustes(id, &antes));
        }
        Ok(problemas)
    }

    /// Lo que no sea de fábrica, en una gráfica que acaba de volver a empezar.
    pub(super) fn reponer_ajustes(&mut self, id: u32) {
        let fabrica = AjustesGrafica::default();
        if self.ajustes != fabrica {
            for problema in self.poner_ajustes(id, &fabrica) {
                self.anotar(problema);
            }
        }
    }

    /// Pone lo fijado y devuelve a fábrica lo que estaba en `antes` y ya no.
    fn poner_ajustes(&mut self, id: u32, antes: &AjustesGrafica) -> Vec<String> {
        let ajustes = self.ajustes.clone();
        let Ok(c) = self.controlador_de(id) else { return Vec::new() };
        let mut hechos: Vec<Result<(), DelModulo>> = Vec::new();
        if ajustes.ventilador != Ventilacion::Automatica || antes.ventilador != Ventilacion::Automatica {
            hechos.push(c.fijar_ventilador(&ajustes.ventilador));
        }
        match (ajustes.potencia, antes.potencia) {
            (Some(vatios), _) => hechos.push(c.fijar_limite_potencia(vatios)),
            (None, Some(_)) => hechos.push(c.limite_potencia().and_then(|l| match l.fabrica {
                Some(vatios) => c.fijar_limite_potencia(vatios),
                None => Err(DelModulo::no_soportado("saber el límite de consumo de fábrica")),
            })),
            (None, None) => {}
        }
        for (i, reloj) in [Reloj::Graficos, Reloj::Memoria].into_iter().enumerate() {
            match (ajustes.relojes[i], antes.relojes[i]) {
                (Some((minimo, maximo)), _) => hechos.push(c.fijar_reloj(reloj, minimo, maximo)),
                (None, Some(_)) => hechos.push(c.rango_reloj(reloj).and_then(|(minimo, maximo)| c.fijar_reloj(reloj, minimo, maximo))),
                (None, None) => {}
            }
        }
        let nombre = c.grafica();
        hechos.into_iter().filter_map(Result::err).map(|f| format!("{}: {}", nombre, f)).collect()
    }
}
