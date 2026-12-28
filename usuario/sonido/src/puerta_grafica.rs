//! El canal con `video` para el audio de las gráficas cuyo códec de
//! HDMI/DisplayPort necesita que ellas lo alimenten
//! (`controlador::remoto::audio_grafica`). Se pide la corriente al abrirlo y al
//! despertar, antes de tocar las tarjetas; se suelta al dormir, con códecs y
//! tarjetas ya suspendidos. Los avisos de la gráfica hacen volver a mirar los
//! pines. Si `video` muere, el canal se suelta y el sonido sigue.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::video::SalidaConSonido;
use controlador::remoto::audio_grafica::{Cliente, Mensaje, leer_aviso};
use nv::interfaz::{modo_espera, senales};
use nv::{Canal, Error};

use crate::fallo::Fallo;
use crate::servicio::Servicio;

/// Salidas que se recuerdan.
const MAX_SALIDAS: usize = 32;

pub struct PuertaGrafica {
    pub clave: u64,
    cliente: Cliente,
    avisos: Canal,
    /// La corriente del audio está pedida.
    pedida: bool,
    cdclk_khz: u32,
    /// Lo que la gráfica dice que tiene con sonido, por gráfica y conector.
    salidas: BTreeMap<(u32, u32), SalidaConSonido>,
}

/// El nombre del monitor de un ELD (CEA-861: largo en los 5 bits bajos del
/// byte 4 y texto desde el 20).
fn nombre_del_eld(eld: &[u8]) -> String {
    let largo = usize::from(eld.get(4).copied().unwrap_or(0) & 0x1f);
    String::from_utf8_lossy(eld.get(20..20 + largo).unwrap_or_default()).into_owned()
}

impl Servicio {
    pub fn abrir_puerta_grafica(&mut self, canal: Canal) -> Result<(), Fallo> {
        self.cerrar_puerta_grafica();
        let cliente = Cliente::nuevo(canal);
        let (avisos, suyo) = Canal::crear().map_err(|e| Fallo::nuevo(e, "CanalCrear de los avisos de la gráfica"))?;
        cliente.suscribir(&suyo).map_err(|f| Fallo::nuevo(Error::Hardware, format!("suscribirse a la gráfica: {}", f)))?;
        let clave = self.siguiente_clave;
        self.puerto
            .observar(&avisos, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
            .map_err(|e| Fallo::nuevo(e, "PuertoObservar de los avisos de la gráfica"))?;
        self.siguiente_clave += 1;
        self.puerta_grafica = Some(PuertaGrafica {
            clave,
            cliente,
            avisos,
            pedida: false,
            cdclk_khz: 0,
            salidas: BTreeMap::new(),
        });
        Ok(())
    }

    fn cerrar_puerta_grafica(&mut self) {
        if let Some(p) = self.puerta_grafica.take() {
            let _ = self.puerto.cancelar_espera(p.clave);
            // Sin quien las pida de vuelta, las funciones cedidas se toman.
            self.gestor.recuperar(None);
        }
    }

    /// Suelta la función de sonido de una gráfica que se va a apagar, si no
    /// suena ni graba nada por ella.
    fn ceder_funcion(&mut self, direccion: u32) -> Result<(), String> {
        if self.en_reposo {
            return Err(String::from("el sistema se está durmiendo"));
        }
        let Some(c) = self.conocidos.iter().find(|c| c.direccion == direccion) else {
            return Err(String::from("la función de sonido de la gráfica la tiene otro que no es `sonido`"));
        };
        let (gid, nombre) = (c.gid, c.nombre.clone());
        if self.gestor.arrancando(gid) {
            return Err(format!("«{}» (el sonido de la gráfica) todavía se está cargando", nombre));
        }
        if let Some(ci) = self.tarjetas.iter().position(|t| t.gestion == Some(gid) && t.puesta()) {
            if self.mezclas.iter().any(|m| m.tarjeta == ci) {
                return Err(format!("está sonando algo por «{}», el sonido de la gráfica", nombre));
            }
            if self.capturas.iter().any(|c| c.tarjeta == ci) || self.cargas.iter().any(|c| c.ci == ci) {
                return Err(format!("«{}», el sonido de la gráfica, se está usando", nombre));
            }
            self.retirar_tarjeta(ci, "se apaga su gráfica");
        }
        if !self.gestor.ceder(gid) {
            return Err(format!("«{}» (el sonido de la gráfica) no se pudo soltar", nombre));
        }
        Ok(())
    }

    /// Pide la corriente y, si la dan, se la hace saber a las tarjetas.
    pub fn pedir_audio_grafica(&mut self) {
        let Some(p) = &mut self.puerta_grafica else { return };
        match p.cliente.pedir_corriente() {
            Ok(c) => {
                p.pedida = true;
                p.cdclk_khz = c.reloj_pantalla_khz;
                for ci in 0..self.tarjetas.len() {
                    self.dar_reloj_grafica(ci);
                }
            }
            Err(f) => {
                p.pedida = false;
                self.anotar_fallo(format!("la gráfica no dio la corriente del audio: {}", f));
            }
        }
    }

    pub fn soltar_audio_grafica(&mut self) {
        let Some(p) = &mut self.puerta_grafica else { return };
        if !core::mem::take(&mut p.pedida) {
            return;
        }
        if let Err(f) = p.cliente.soltar_corriente() {
            self.anotar_fallo(format!("al soltar la corriente del audio de la gráfica: {}", f));
        }
    }

    fn dar_reloj_grafica(&mut self, ci: usize) {
        let Some(khz) = self.puerta_grafica.as_ref().filter(|p| p.pedida && p.cdclk_khz != 0).map(|p| p.cdclk_khz) else {
            return;
        };
        if let Some(m) = self.tarjetas.get_mut(ci).and_then(|t| t.mando_mut()) {
            m.fijar_reloj_grafica(khz);
        }
    }

    /// Una tarjeta que no ve el códec de su gráfica: con ella alimentándolo se
    /// vuelve a enumerar su enlace, una vez por cada despertar y solo si nada
    /// suena ni se está cargando en ella.
    pub fn buscar_codec_grafica(&mut self, ci: usize) {
        self.dar_reloj_grafica(ci);
        if self.en_reposo || !self.puerta_grafica.as_ref().is_some_and(|p| p.pedida) {
            return;
        }
        let ocupada = self.mezclas.iter().any(|m| m.tarjeta == ci)
            || self.capturas.iter().any(|c| c.tarjeta == ci)
            || self.cargas.iter().any(|c| c.ci == ci);
        let Some(t) = self.tarjetas.get_mut(ci) else { return };
        if ocupada || t.enumerada || !t.mando().is_some_and(|m| m.falta_codec_grafica()) {
            return;
        }
        t.enumerada = true;
        let nombre = t.nombre.clone();
        let Some(p) = &self.puerta_grafica else { return };
        let cliente = p.cliente.clone();
        if let Err(f) = cliente.despertar_codec(true) {
            self.anotar_fallo(format!("{}: despertar el códec de la gráfica: {}", nombre, f));
        }
        let hecho = self.tarjetas[ci].mando_mut().map(|m| m.enumerar_de_nuevo());
        if let Err(f) = cliente.despertar_codec(false) {
            self.anotar_fallo(format!("{}: despertar el códec de la gráfica: {}", nombre, f));
        }
        match hecho {
            Some(Ok(())) => {
                let mut notas = Vec::new();
                self.reponer(ci, &mut notas);
                if let Some(m) = self.tarjetas[ci].mando_mut() {
                    notas.extend(m.continuar());
                }
                for n in notas {
                    self.anotar_energia(format!("{}: {}", nombre, n));
                }
                self.recoger_fallos(ci);
                self.tomar_hijos(ci);
                self.refrescar(ci);
            }
            // Las que no saben enumerar de nuevo se quedan como estaban.
            Some(Err(f)) => self.anotar_energia(format!("{}: sin el códec de la gráfica: {}", nombre, f)),
            None => {}
        }
    }

    /// Lo que llegó por el canal de avisos.
    pub fn atender_avisos_grafica(&mut self) {
        let (mut cambio, mut apareci, mut pedidos) = (false, false, Vec::new());
        loop {
            let Some(p) = &mut self.puerta_grafica else { return };
            match p.avisos.leer() {
                Ok(m) => match leer_aviso(&m.datos) {
                    Ok(Mensaje::Salida(a)) => {
                        let clave = (a.grafica, a.salida.conector);
                        if !a.conectada {
                            p.salidas.remove(&clave);
                        } else if p.salidas.len() < MAX_SALIDAS || p.salidas.contains_key(&clave) {
                            p.salidas.insert(clave, a.salida);
                            apareci = true;
                        }
                        cambio = true;
                    }
                    Ok(otro) => pedidos.push(otro),
                    Err(f) => self.anotar_fallo(format!("aviso de la gráfica: {}", f)),
                },
                Err(Error::DebeEsperar) => break,
                Err(Error::FormatoInvalido | Error::Interrumpido) => {}
                Err(_) => {
                    self.cerrar_puerta_grafica();
                    self.anotar_fallo(String::from("video cerró el canal del audio de la gráfica"));
                    break;
                }
            }
        }
        for pedido in pedidos {
            match pedido {
                Mensaje::Liberar(direccion) => {
                    let hecho = self.ceder_funcion(direccion);
                    let Some(p) = &self.puerta_grafica else { return };
                    if let Err(f) = p.cliente.cedido(direccion, &hecho) {
                        self.anotar_fallo(format!("al contestar a video sobre el sonido de la gráfica: {}", f));
                    }
                }
                Mensaje::Devolver(direccion) => {
                    let gid = self.conocidos.iter().find(|c| c.direccion == direccion).map(|c| c.gid);
                    if gid.is_some() {
                        self.gestor.recuperar(gid);
                    }
                }
                Mensaje::Salida(_) => {}
            }
        }
        // Una gráfica que arrancó después de abrirse la puerta: su reloj y el
        // códec que le faltara a alguna tarjeta.
        if apareci && !self.en_reposo {
            if self.puerta_grafica.as_ref().is_some_and(|p| p.pedida && p.cdclk_khz == 0) {
                self.pedir_audio_grafica();
            }
            for ci in 0..self.tarjetas.len() {
                if self.tarjetas[ci].mando().is_some_and(|m| m.falta_codec_grafica()) {
                    self.tarjetas[ci].enumerada = false;
                    self.buscar_codec_grafica(ci);
                }
            }
        }
        // Dormido, los pines se vuelven a medir al despertar.
        if cambio && !self.en_reposo {
            if let Err(f) = self.revisar() {
                self.anotar_fallo(format!("al mirar los pines tras un aviso de la gráfica: {}", f));
            }
        }
    }

    /// Las líneas del informe.
    pub fn informe_grafica(&self) -> Vec<String> {
        let Some(p) = &self.puerta_grafica else { return Vec::new() };
        let corriente = if p.pedida { "pedida" } else { "suelta" };
        let mut lineas = alloc::vec![format!("audio de la gráfica: corriente {}, reloj de pantalla {} kHz", corriente, p.cdclk_khz)];
        lineas.extend(p.salidas.iter().map(|((g, _), s)| {
            let tipo = if s.displayport { "DisplayPort" } else { "HDMI" };
            format!("  gráfica {}, conector {} ({}): «{}», ELD de {} bytes", g, s.conector, tipo, nombre_del_eld(&s.eld), s.eld.len())
        }));
        lineas
    }
}
