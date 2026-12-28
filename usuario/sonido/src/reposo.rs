//! Energía: lo que el servicio hace cuando el sistema va a dormir
//! (`SUSPENDIENDO`) y cuando despierta, de S3 o de S4, o cuando se cancela una
//! suspensión o una hibernación (`REANUDADO`). Los eventos llegan por el
//! oyente de `biblioteca::energia`, que el servicio observa en su puerto.
//!
//! - **Al dormir**: se suspenden los códecs y después cada tarjeta, que detiene
//!   sus flujos, y hasta que llegue `REANUDADO` el servicio no toca el
//!   hardware: las peticiones que lo usarían reciben `Ocupado` con la causa.
//!   Con eso se da la conformidad de este manejador.
//! - **Al despertar**, por cada tarjeta: su `reanudar` (conserva lo que tenía o
//!   se vuelve a tomar); si se volvió a tomar, el de cada códec (que repone
//!   avisos, rutas y arreglos y vuelve a medir), `reprogramar` sus flujos y
//!   `conectar` otra vez cada flujo abierto; y `continuar`, que arranca lo que
//!   corría. Un flujo que no se pudo reponer queda con su avería completa, que
//!   el cliente recibe en su próxima petición. Una tarjeta que no vuelve se
//!   suelta y el gestor la pide otra vez. La que terminó de cargar mientras se
//!   dormía se arma al final.
//!
//! Lo que pasa queda en el registro de energía (el informe lo muestra) y, si
//! se tuvo que volver a tomar un controlador o algo falló, completo en la
//! consola (D-035).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::eprintln;

use crate::fallo::Fallo;
use crate::servicio::Servicio;

/// Renglones del registro de energía que se guardan.
const MAX_REGISTRO: usize = 64;

impl Servicio {
    /// Lo que llegó de los eventos de energía.
    pub fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & nv::energia::SUSPENDIENDO != 0 {
            self.preparar_suspension();
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & nv::energia::REANUDADO != 0 {
            self.reanudar();
        }
    }

    /// Anota en el registro de energía (acotado).
    pub(crate) fn anotar_energia(&mut self, texto: String) {
        if self.registro_energia.len() >= MAX_REGISTRO {
            self.registro_energia.remove(0);
        }
        self.registro_energia.push(texto);
    }

    /// Mensaje de las peticiones que usarían el hardware mientras se duerme.
    pub fn error_en_reposo(&self) -> Fallo {
        Fallo::nuevo(
            nv::Error::Ocupado,
            "el sistema se está durmiendo: el servicio no toca los controladores de audio hasta que llegue REANUDADO; vuelva a pedirlo",
        )
    }

    /// Antes de dormir: suspende códecs y tarjetas y deja de usar el hardware.
    fn preparar_suspension(&mut self) {
        self.en_reposo = true;
        // Lo que esté cargando lo suspende el gestor cuando termine.
        self.gestor.dormir();
        let mut notas = Vec::new();
        for s in self.sueltos.iter_mut() {
            notas.extend(s.mando().suspender());
        }
        for t in self.tarjetas.iter_mut() {
            let nombre = t.nombre.clone();
            for c in t.codecs.iter_mut().flatten() {
                let puerto = c.puerto;
                if let Some(m) = c.mando() {
                    notas.extend(m.suspender().into_iter().map(|n| format!("{} códec {}: {}", nombre, puerto, n)));
                }
            }
            if let Some(m) = t.mando_mut() {
                notas.extend(m.suspender().into_iter().map(|n| format!("{}: {}", nombre, n)));
            }
        }
        self.gestor.dormidos();
        // Con códecs y tarjetas quietos, la gráfica ya se puede dormir.
        self.soltar_audio_grafica();
        for t in self.tarjetas.iter_mut() {
            t.enumerada = false;
        }
        for n in notas {
            self.anotar_energia(format!("SUSPENDIENDO: {}", n));
        }
        self.anotar_energia(String::from("SUSPENDIENDO: sin tocar el hardware hasta REANUDADO"));
    }

    /// Despertó o se canceló.
    fn reanudar(&mut self) {
        self.en_reposo = false;
        self.gestor.despertar();
        // Antes de tocar ninguna tarjeta: la gráfica contesta cuando ya volvió.
        self.pedir_audio_grafica();
        let (mut retomados, mut fallidos) = (0u32, 0u32);
        let mut fallo_suelto = Vec::new();
        for s in self.sueltos.iter_mut() {
            if let Err(f) = s.mando().reanudar() {
                fallo_suelto.push(format!("un códec que espera tarjeta no se reanudó: {}", f));
            }
        }
        for f in fallo_suelto {
            fallidos += 1;
            self.anotar_fallo(f);
        }
        for ci in 0..self.tarjetas.len() {
            let nombre = self.tarjetas[ci].nombre.clone();
            let Some(resultado) = self.tarjetas[ci].mando_mut().map(|m| m.reanudar()) else { continue };
            match resultado {
                Ok(r) => {
                    let mut notas = r.notas;
                    if r.retomado {
                        self.reponer(ci, &mut notas);
                    }
                    if let Some(m) = self.tarjetas[ci].mando_mut() {
                        notas.extend(m.continuar());
                    }
                    let resumen = if r.retomado { "volvió a tomar el controlador" } else { "conserva su configuración" };
                    self.anotar_energia(format!("REANUDADO: {}: {}", nombre, resumen));
                    for n in &notas {
                        self.anotar_energia(format!("REANUDADO: {}: {}", nombre, n));
                    }
                    if r.retomado {
                        retomados += 1;
                        eprintln!("sonido: {}: reanudado: {}: {}", nombre, resumen, notas.join("; "));
                    }
                    self.recoger_fallos(ci);
                    self.refrescar(ci);
                }
                Err(f) => {
                    fallidos += 1;
                    self.anotar_energia(format!("REANUDADO: {}: FALLÓ: {}", nombre, f));
                    self.anotar_fallo(format!("{}: no se pudo reanudar: {}", nombre, f));
                    // Se suelta (sus flujos reciben la causa) y el gestor la
                    // pide de nuevo.
                    self.retirar_tarjeta(ci, &format!("no volvió al reanudar: {}", f));
                }
            }
        }
        for ci in 0..self.tarjetas.len() {
            if self.tarjetas[ci].por_armar && self.tarjetas[ci].puesta() {
                self.tarjetas[ci].por_armar = false;
                self.arrancar_tarjeta(ci);
            }
        }
        for ci in 0..self.tarjetas.len() {
            self.buscar_codec_grafica(ci);
        }
        // Los de clientes que se fueron mientras se dormía.
        if let Err(e) = self.soltar_mezclas_vacias().and(self.soltar_capturas_vacias()) {
            self.anotar_fallo(format!("al reanudar: {}", e));
        }
        if let Some(o) = &self.energia {
            o.anotar_reanudado(retomados > 0, fallidos > 0);
        }
    }

    /// Lo que se había hecho en los códecs de una tarjeta que se volvió a tomar.
    pub(crate) fn reponer(&mut self, ci: usize, notas: &mut Vec<String>) {
        for c in self.tarjetas[ci].codecs.iter_mut().flatten() {
            let puerto = c.puerto;
            let Some(m) = c.mando() else { continue };
            match m.reanudar() {
                Ok(r) => notas.extend(r.notas.into_iter().map(|n| format!("códec {}: {}", puerto, n))),
                Err(f) => notas.push(format!("códec {}: {}", puerto, f)),
            }
        }
        if let Some(m) = self.tarjetas[ci].mando_mut() {
            notas.extend(m.reprogramar());
        }
        // Las capturas primero preparan su ruta; las salidas la repuso el códec.
        for k in (0..self.capturas.len()).rev() {
            let c = &self.capturas[k];
            if c.tarjeta != ci {
                continue;
            }
            let (codec, punto, enlace, volumen) = (c.codec, c.punto, c.enlace, self.entradas[c.entrada].volumen);
            let que = format!("captura de «{}»", self.entradas[c.entrada].nombre);
            let resultado = self
                .preparar_punto(ci, codec, punto, volumen, false)
                .and_then(|_| self.conectar_punto(ci, codec, punto, &enlace));
            if let Err(f) = resultado {
                let f = Fallo::from(f).en("al reanudar");
                notas.push(format!("{}: no se pudo volver a enganchar: {}", que, f));
                self.averiar_captura(k, f);
            }
        }
        for mi in (0..self.mezclas.len()).rev() {
            let m = &self.mezclas[mi];
            if m.tarjeta != ci {
                continue;
            }
            let (codec, punto, enlace, altavoz) = (m.codec, m.punto, m.enlace, m.altavoz);
            let s = &self.salidas[m.salida];
            let (volumen, silencio) = (s.volumen, s.silencio);
            let que = format!("mezcla de «{}»", s.nombre);
            if let Err(f) = self.conectar_punto(ci, codec, punto, &enlace) {
                let f = Fallo::from(f).en("al reanudar");
                notas.push(format!("{}: no se pudo volver a enganchar: {}", que, f));
                self.averiar_mezcla(mi, f);
            } else if altavoz {
                self.conectar_amplificadores(ci, &enlace, volumen, silencio);
            }
        }
    }

    /// `ENERGIA`: si el servicio oye los eventos de energía y lo que ha hecho
    /// con ellos (`biblioteca::energia::InformeEnergia`).
    pub fn op_energia(&self, posicion: usize, id: u32) -> Result<(), Fallo> {
        let informe = match &self.energia {
            Some(o) => o.informe(),
            None => nv::energia::InformeEnergia::default(),
        };
        self.responder(posicion, id, sonido::Respuesta::default(), "", &informe.a_bytes())
    }
}
