//! El canal por el que `sonido` atiende el audio de las gráficas que lo
//! necesitan y suelta el de una que se va a apagar
//! (`controlador::remoto::audio_grafica`). No es una conexión de video. Sin una
//! gráfica que lo pida no existe.
//!
//! Al dormir, `sonido` suspende sus códecs y suelta la corriente antes de que
//! las gráficas se duerman (se le espera `PLAZO_SOLTAR`); al despertar, su
//! petición de corriente se contesta cuando las gráficas ya volvieron. Si
//! `sonido` muere se suelta todo y las gráficas siguen.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::Causa;
use controlador::Fallo as FalloModulo;
use controlador::familias::video::{CorrienteAudio, SalidaConSonido};
use controlador::remoto::audio_grafica::{self as red, Pedido};
use nv::canal::{Buzon, Peticion};
use nv::interfaz::{modo_espera, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error};

use super::{Servicio, alimentacion};
use super::peticiones::Fallo;

/// Lo que se espera antes de dormir a que `sonido` suelte la corriente.
const PLAZO_SOLTAR: Duracion = Duracion::desde_s(3);
/// Lo que se espera a que `sonido` suelte la función de una gráfica.
const PLAZO_CEDER: Duracion = Duracion::desde_s(3);
/// Conectores con sonido que se siguen.
const MAX_SALIDAS: usize = 32;

pub struct PuertaSonido {
    pub clave: u64,
    canal: Canal,
    pub(super) avisos: Option<Buzon>,
    /// `sonido` tiene pedida la corriente.
    pedida: bool,
    /// Una petición de corriente que llegó mientras se dormía.
    pendiente: Option<u32>,
    /// Lo que se avisó: gráfica y salida.
    avisadas: Vec<(u32, SalidaConSonido)>,
    /// La última respuesta a un pedido de soltar: la función y cómo quedó.
    cedido: Option<(u32, Result<(), String>)>,
}

impl Servicio {
    /// Las gráficas en marcha cuyo códec de sonido las necesita.
    fn graficas_con_sonido(&mut self) -> Vec<u32> {
        let mut g = self.en_marcha();
        g.retain(|&id| self.controlador_de(id).is_ok_and(|c| c.sonido_grafica().is_some()));
        g
    }

    /// Ofrece por `canal` el audio de las gráficas; reemplaza a la puerta
    /// anterior.
    pub(super) fn abrir_puerta_sonido(&mut self, canal: Canal) -> Result<(), Fallo> {
        if self.graficas_con_sonido().is_empty() && !self.hay_sonido_que_soltar() {
            return Err(Fallo::nuevo(
                Error::NoSoportado,
                String::from("ninguna gráfica necesita avisarse con el sonido"),
            ));
        }
        self.cerrar_puerta_sonido();
        let clave = self.siguiente_clave;
        self.puerto
            .observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
            .map_err(|e| Fallo::nucleo("observar la puerta del sonido", e))?;
        self.siguiente_clave += 1;
        self.puerta_sonido =
            Some(PuertaSonido { clave, canal, avisos: None, pedida: false, pendiente: None, avisadas: Vec::new(), cedido: None });
        Ok(())
    }

    /// Con más de una gráfica, si alguna trae su función de sonido hará falta
    /// pedir que la suelten para apagarla.
    fn hay_sonido_que_soltar(&self) -> bool {
        if self.acpi.is_none() || self.graficas.len() < 2 {
            return false;
        }
        let Ok((lista, _)) = self.aparatos.listar() else { return false };
        self.graficas.iter().any(|g| alimentacion::tiene_sonido(&lista, &g.aparato))
    }

    /// Le pide a `sonido` que suelte la función en `direccion` y espera su
    /// respuesta. Si falla o no contesta, se le dice que la puede tomar.
    pub(super) fn ceder_sonido(&mut self, direccion: u32) -> Result<(), String> {
        let sin_canal = || String::from("el sonido de la gráfica tiene dueño y no hay canal con `sonido` para pedirle que lo suelte");
        let Some(p) = &mut self.puerta_sonido else { return Err(sin_canal()) };
        p.cedido = None;
        let Some(buzon) = &mut p.avisos else { return Err(sin_canal()) };
        buzon
            .enviar(&red::armar_liberar(direccion, true))
            .map_err(|e| format!("pedir a `sonido` que suelte: {} ({:?})", e.nombre(), e))?;
        let limite = Instante::ahora().mas(PLAZO_CEDER);
        let hecho = loop {
            let Some(p) = &mut self.puerta_sonido else { return Err(sin_canal()) };
            if let Some((d, hecho)) = p.cedido.take()
                && d == direccion
            {
                break hecho;
            }
            if limite.vencido() {
                break Err(String::from("`sonido` no contestó a tiempo"));
            }
            match p.canal.esperar_peticion(limite.plazo()) {
                Ok(x) => self.pedido_de_sonido(x),
                Err(Error::FormatoInvalido | Error::Interrumpido | Error::DebeEsperar | Error::PlazoVencido) => {}
                Err(_) => {
                    self.cerrar_puerta_sonido();
                    return Err(String::from("`sonido` cerró el canal"));
                }
            }
        };
        if hecho.is_err() {
            self.devolver_sonido(direccion);
        }
        hecho
    }

    /// `sonido` puede volver a tomar la función.
    pub(super) fn devolver_sonido(&mut self, direccion: u32) {
        if let Some(buzon) = self.puerta_sonido.as_mut().and_then(|p| p.avisos.as_mut())
            && let Err(e) = buzon.enviar(&red::armar_liberar(direccion, false))
        {
            self.anotar(format!("no se pudo devolver a `sonido` el sonido de una gráfica: {} ({:?})", e.nombre(), e));
        }
    }

    pub(super) fn atender_puerta_sonido(&mut self) {
        loop {
            let Some(p) = &self.puerta_sonido else { return };
            match p.canal.leer_peticion() {
                Ok(x) => self.pedido_de_sonido(x),
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido | Error::Interrumpido) => {}
                Err(_) => return self.cerrar_puerta_sonido(),
            }
        }
    }

    fn pedido_de_sonido(&mut self, p: Peticion) {
        let dormido = self.dormido;
        let apagada = || FalloModulo::nuevo(Causa::Suspendido, "el sistema se está durmiendo");
        let respuesta = match red::leer_pedido(&p.datos, p.manijas) {
            Ok(Pedido::Suscribir(avisos)) => {
                // Lo que sigue cedido (se volvió a abrir la puerta) se vuelve a pedir.
                let cedidas: Vec<u32> = self.graficas.iter().flat_map(|g| g.sonidos.iter().copied()).collect();
                if let Some(s) = &mut self.puerta_sonido {
                    let mut buzon = Buzon::nuevo(avisos);
                    for d in cedidas {
                        let _ = buzon.enviar(&red::armar_liberar(d, true));
                    }
                    s.avisos = Some(buzon);
                    s.avisadas.clear();
                }
                red::contestar()
            }
            Ok(Pedido::Pedir) if dormido => {
                if let Some(s) = &mut self.puerta_sonido {
                    s.pendiente = Some(p.id);
                }
                return;
            }
            Ok(Pedido::Pedir) => self.dar_corriente_al_sonido(),
            Ok(Pedido::Soltar) => {
                self.soltar_corriente_del_sonido();
                red::contestar()
            }
            Ok(Pedido::Cedido { direccion, resultado }) => {
                if let Some(s) = &mut self.puerta_sonido {
                    s.cedido = Some((direccion, resultado));
                }
                red::contestar()
            }
            Ok(Pedido::Despertar(_)) if dormido => red::rechazar(&apagada()),
            Ok(Pedido::Despertar(si)) => {
                let mut fallo = None;
                for id in self.graficas_con_sonido() {
                    if let Ok(c) = self.controlador_de(id)
                        && let Some(s) = c.sonido_grafica()
                        && let Err(f) = s.despertar_codec(si)
                    {
                        fallo = Some(f);
                    }
                }
                fallo.map_or_else(red::contestar, |f| red::rechazar(&f))
            }
            Err(f) => red::rechazar(&f),
        };
        // Si ya cerró, la próxima lectura lo dice.
        if let Some(s) = &self.puerta_sonido {
            let _ = s.canal.responder(p.id, &respuesta);
        }
    }

    /// Pide la corriente en todas las que la necesitan. Falla solo si ninguna
    /// la dio.
    fn dar_corriente_al_sonido(&mut self) -> Vec<u8> {
        let mut dada: Option<CorrienteAudio> = None;
        let mut fallo = None;
        for id in self.graficas_con_sonido() {
            let Ok(c) = self.controlador_de(id) else { continue };
            let Some(s) = c.sonido_grafica() else { continue };
            match s.pedir_corriente() {
                Ok(c) => {
                    // La integrada es la que dice el reloj (HD Audio de Haswell).
                    if dada.is_none_or(|d| d.reloj_pantalla_khz == 0) {
                        dada = Some(c);
                    }
                }
                Err(f) => {
                    self.anotar(format!("FALLO al encender el audio de la gráfica {}: {}", id, f));
                    fallo = Some(f);
                }
            }
        }
        // Pedida aunque todavía no haya gráfica que la dé: la que arranque la enciende.
        if let Some(s) = &mut self.puerta_sonido {
            s.pedida = true;
        }
        match (dada, fallo) {
            (Some(c), _) => red::contestar_corriente(c),
            (None, Some(f)) => red::rechazar(&f),
            (None, None) => red::contestar_corriente(CorrienteAudio { reloj_pantalla_khz: 0 }),
        }
    }

    fn soltar_corriente_del_sonido(&mut self) {
        for id in self.graficas_con_sonido() {
            if let Ok(c) = self.controlador_de(id)
                && let Some(s) = c.sonido_grafica()
            {
                s.soltar_corriente();
            }
        }
        if let Some(s) = &mut self.puerta_sonido {
            s.pedida = false;
        }
    }

    /// Una gráfica que arranca (o vuelve) con el sonido ya pidiendo corriente.
    pub(super) fn dar_corriente_a(&mut self, id: u32) {
        if self.dormido || !self.puerta_sonido.as_ref().is_some_and(|p| p.pedida) {
            return;
        }
        if let Ok(c) = self.controlador_de(id)
            && let Some(s) = c.sonido_grafica()
            && let Err(f) = s.pedir_corriente()
        {
            self.anotar(format!("FALLO al encender el audio de la gráfica {}: {}", id, f));
        }
    }

    /// Manda lo que cambió en las salidas con sonido desde la vez pasada.
    pub(super) fn avisar_sonido(&mut self) {
        if self.puerta_sonido.as_ref().is_none_or(|p| p.avisos.is_none()) {
            return;
        }
        let mut ahora: Vec<(u32, SalidaConSonido)> = Vec::new();
        for id in self.graficas_con_sonido() {
            if let Ok(c) = self.controlador_de(id)
                && let Some(s) = c.sonido_grafica()
            {
                ahora.extend(s.salidas().into_iter().map(|x| (id, x)));
            }
        }
        ahora.truncate(MAX_SALIDAS);
        let Some(p) = &mut self.puerta_sonido else { return };
        if p.avisadas == ahora {
            return;
        }
        let Some(buzon) = &mut p.avisos else { return };
        let mut mensajes = Vec::new();
        for (g, s) in &p.avisadas {
            if !ahora.iter().any(|(h, n)| h == g && n.conector == s.conector) {
                mensajes.push(red::armar_aviso(*g, false, s));
            }
        }
        for par in &ahora {
            if !p.avisadas.contains(par) {
                mensajes.push(red::armar_aviso(par.0, true, &par.1));
            }
        }
        for m in mensajes {
            if buzon.enviar(&m) == Err(Error::ParCerrado) {
                p.avisos = None;
                break;
            }
        }
        p.avisadas = ahora;
    }

    pub(super) fn cerrar_puerta_sonido(&mut self) {
        if self.puerta_sonido.is_none() {
            return;
        }
        if !self.dormido {
            self.soltar_corriente_del_sonido();
        }
        if let Some(p) = self.puerta_sonido.take() {
            let _ = self.puerto.cancelar_espera(p.clave);
        }
    }

    /// Antes de dormir las gráficas, con las salidas ya sin sonido: espera a que
    /// `sonido` haya suspendido sus códecs y soltado la corriente.
    pub(super) fn dormir_puerta_sonido(&mut self) {
        self.avisar_sonido();
        let limite = Instante::ahora().mas(PLAZO_SOLTAR);
        loop {
            let Some(p) = &self.puerta_sonido else { return };
            if !p.pedida {
                return;
            }
            match p.canal.esperar_peticion(limite.plazo()) {
                Ok(x) => self.pedido_de_sonido(x),
                Err(Error::FormatoInvalido | Error::Interrumpido | Error::DebeEsperar) => {}
                Err(Error::PlazoVencido) => {
                    self.anotar(String::from("FALLO el sonido no soltó la corriente a tiempo: las gráficas se duermen igual"));
                    if let Some(p) = &mut self.puerta_sonido {
                        p.pedida = false;
                    }
                    return;
                }
                Err(_) => return self.cerrar_puerta_sonido(),
            }
            if limite.vencido() {
                if let Some(p) = &mut self.puerta_sonido {
                    p.pedida = false;
                }
                return;
            }
        }
    }

    /// Las gráficas ya despertaron: se contesta lo que esperaba.
    pub(super) fn despertar_puerta_sonido(&mut self) {
        let Some(id) = self.puerta_sonido.as_mut().and_then(|p| p.pendiente.take()) else { return };
        let respuesta = self.dar_corriente_al_sonido();
        if let Some(p) = &self.puerta_sonido {
            let _ = p.canal.responder(id, &respuesta);
        }
    }
}
