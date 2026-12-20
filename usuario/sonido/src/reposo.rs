//! Energía: lo que el servicio hace cuando el sistema va a dormir
//! (`SUSPENDIENDO`) y cuando despierta, de S3 o de S4, o cuando se cancela una
//! suspensión o una hibernación (`REANUDADO`). Los eventos llegan por el
//! oyente de `biblioteca::energia`, que el servicio observa en su puerto.
//!
//! - **Al dormir**: los flujos que corren se detienen (`RUN` = 0; cada uno
//!   queda `pausado`) y, hasta que llegue `REANUDADO`, el servicio no toca el
//!   hardware: las peticiones que lo usarían reciben `Ocupado` con la causa.
//!   Con eso se da la conformidad de este manejador.
//! - **Al despertar**, por cada controlador:
//!   1. Si conserva lo que se le programó (`GCTL.CRST`, CORB y RIRB en la
//!      memoria de DMA propia y encendidos, interrupciones), solo se pide otra
//!      interrupción (el aparato la pierde con su configuración PCI) y se
//!      vuelven a arrancar los flujos que estaban corriendo.
//!   2. Si no (el firmware lo reinició), se vuelve a tomar: bus maestro,
//!      reinicio CRST, CORB y RIRB en la memoria de DMA que ya tenía fijada,
//!      interrupción nueva y prueba de verbos; cada códec vuelve a D0 y se
//!      comprueba que es el mismo; se repite lo que el servicio había hecho en
//!      los códecs (aviso de presencia de cada pin, rutas de salida y de
//!      entrada preparadas, formato y flujo de cada conversor con un flujo
//!      abierto); se vuelve a programar cada flujo con lo que le falta por
//!      sonar al comienzo de su anillo y los que corrían se arrancan; y se
//!      vuelve a medir cada pin con aviso para que los suscriptores sepan lo
//!      que cambió mientras no se miraba.
//!   Un flujo que no se pudo reponer queda detenido con su avería completa,
//!   que el cliente recibe en su próxima petición.
//!
//! Lo que pasa queda en el registro de energía (el informe lo muestra) y, si
//! se tuvo que volver a tomar un controlador o algo falló, completo en la
//! consola (D-035).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;
use nv::eprintln;
use sonido::{conexion, tipo_salida};

use crate::fallo::Fallo;
use crate::hdmi;
use crate::registros::*;
use crate::ruta;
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
    fn anotar_energia(&mut self, texto: String) {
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

    /// Antes de dormir: detiene los flujos que corren y deja de usar el hardware.
    fn preparar_suspension(&mut self) {
        self.en_reposo = true;
        let mut detenidos = 0;
        for f in self.flujos.iter_mut() {
            if !f.hw.corriendo {
                continue;
            }
            let ctl = &mut self.controladores[f.ctl];
            f.hw.actualizar(ctl);
            f.hw.detener(ctl);
            f.hw.pausado = true;
            detenidos += 1;
        }
        self.anotar_energia(format!("SUSPENDIENDO: {} flujos detenidos; sin tocar el hardware hasta REANUDADO", detenidos));
    }

    /// Despertó o se canceló: cada controlador conserva su configuración o se
    /// vuelve a tomar (ver el comienzo del archivo).
    fn reanudar(&mut self) {
        self.en_reposo = false;
        let (mut retomados, mut fallidos) = (0u32, 0u32);
        for i in 0..self.controladores.len() {
            let nombre = self.controladores[i].nombre.clone();
            match self.reanudar_controlador(i) {
                Ok((retomado, notas)) => {
                    let resumen = if retomado { "volvió a tomar el controlador" } else { "conserva su configuración" };
                    self.anotar_energia(format!("REANUDADO: {}: {}", nombre, resumen));
                    for n in &notas {
                        self.anotar_energia(format!("REANUDADO: {}: {}", nombre, n));
                    }
                    if retomado {
                        retomados += 1;
                        eprintln!("sonido: {}: reanudado: {}: {}", nombre, resumen, notas.join("; "));
                    }
                }
                Err(texto) => {
                    fallidos += 1;
                    self.anotar_energia(format!("REANUDADO: {}: FALLÓ: {}", nombre, texto));
                    eprintln!("sonido: {}: no se pudo reanudar: {}", nombre, texto);
                    self.fallos.push(format!("{}: no se pudo reanudar: {}", nombre, texto));
                    // Sus flujos no se pueden usar: el cliente recibe la causa.
                    for f in self.flujos.iter_mut().filter(|f| f.ctl == i) {
                        f.hw.pausado = false;
                        f.hw.interrumpido = false;
                        if f.hw.averia.is_none() {
                            f.hw.averia = Some(Fallo::hardware(format!("el controlador {} no volvió al reanudar: {}", nombre, texto)));
                        }
                    }
                }
            }
        }
        if let Some(o) = &self.energia {
            o.anotar_reanudado(retomados > 0, fallidos > 0);
        }
    }

    /// Un controlador al reanudar. `Ok((retomado, notas))`; `Err` es la causa
    /// completa de por qué no volvió.
    fn reanudar_controlador(&mut self, i: usize) -> Result<(bool, Vec<String>), String> {
        let clave = 1 + i as u64;
        let mut notas: Vec<String> = Vec::new();
        let razon = self.controladores[i].razon_para_retomar();
        let Some(razon) = razon else {
            // Conserva su configuración: solo la interrupción es nueva.
            self.controladores[i].renovar_interrupcion(&self.puerto, clave);
            self.controladores[i].habilitar_interrupciones();
            let arrancados = self.arrancar_pausados(i, &mut notas);
            notas.push(format!("interrupción nueva ({}); {} flujos vueltos a arrancar", self.controladores[i].nombre_irq(), arrancados));
            return Ok((false, notas));
        };
        notas.push(format!("no conserva su configuración: {}", razon));
        // 1. Controlador: reinicio, CORB y RIRB, interrupción.
        self.controladores[i].retomar(&self.puerto, clave).map_err(|f| format!("volver a tomar el controlador: {}", f))?;
        notas.push(format!("reiniciado; CORB y RIRB otra vez; interrupción {}", self.controladores[i].nombre_irq()));
        // 2. Códecs: D0 y mismo vendedor.
        for ic in 0..self.codecs.len() {
            if self.codecs[ic].ctl != i {
                continue;
            }
            let d = self.codecs[ic].codec.direccion;
            if self.controladores[i].codecs & (1 << d) == 0 {
                return Err(format!("el códec {} no aparece en STATESTS ({:#06x}) tras reiniciar", d, self.controladores[i].codecs));
            }
            let avisos = self.codecs[ic].codec.reponer(&mut self.controladores[i]).map_err(|f| format!("códec {}: {}", d, f))?;
            for a in avisos {
                notas.push(format!("códec {}: {}", d, a));
            }
        }
        // 3. Lo que el servicio había armado en los códecs.
        self.reponer_rutas(i, &mut notas);
        // 4. Interrupciones del controlador y flujos.
        self.controladores[i].habilitar_interrupciones();
        self.reponer_flujos(i, &mut notas);
        // 5. Lo que cambió mientras no se miraba (pines con aviso).
        for ic in 0..self.codecs.len() {
            if self.codecs[ic].ctl == i {
                let d = self.codecs[ic].codec.direccion;
                self.controladores[i].no_solicitadas.push((d, 0));
            }
        }
        self.atender_no_solicitadas(i);
        Ok((true, notas))
    }

    /// Vuelve a arrancar los flujos de `i` que se pausaron para dormir (el
    /// controlador no se reinició).
    fn arrancar_pausados(&mut self, i: usize, notas: &mut Vec<String>) -> usize {
        let mut n = 0;
        for f in self.flujos.iter_mut().filter(|f| f.ctl == i) {
            if f.hw.pausado || f.hw.interrumpido {
                f.hw.pausado = false;
                f.hw.interrumpido = false;
                if f.hw.averia.is_none() {
                    f.hw.iniciar(&mut self.controladores[i]);
                    n += 1;
                } else {
                    notas.push(format!("flujo {}: no se arranca, tiene una avería pendiente", f.id));
                }
            }
        }
        n
    }

    /// Repite en los códecs del controlador `i` el aviso de presencia de cada
    /// pin y las rutas de salida y de entrada que estaban preparadas.
    fn reponer_rutas(&mut self, i: usize, notas: &mut Vec<String>) {
        for si in 0..self.salidas.len() {
            if self.salidas[si].ctl != i {
                continue;
            }
            let cd = self.salidas[si].codec;
            let (codec, ctl) = (&self.codecs[cd].codec, &mut self.controladores[i]);
            let s = &self.salidas[si];
            if let (Some(et), Some(w)) = (s.etiqueta_aviso, codec.widget(s.pin))
                && let Err(f) = ruta::armar_aviso(ctl, codec.direccion, w, et)
            {
                notas.push(format!("{}: no se pudo volver a pedir el aviso de presencia: {}", s.nombre, f));
            }
            if s.preparada {
                match ruta::preparar_salida(ctl, codec, &s.ruta, s.volumen, s.silencio) {
                    Ok(db) => self.salidas[si].decimas_db = db,
                    Err(f) => {
                        let t = format!("{}: no se pudo volver a armar la ruta de salida: {}", self.salidas[si].nombre, f);
                        notas.push(t.clone());
                        self.salidas[si].aviso = format!("{}{}al reanudar: {}", self.salidas[si].aviso, if self.salidas[si].aviso.is_empty() { "" } else { " · " }, f);
                    }
                }
            }
        }
        for ei in 0..self.entradas.len() {
            if self.entradas[ei].ctl != i {
                continue;
            }
            let cd = self.entradas[ei].codec;
            let (codec, ctl) = (&self.codecs[cd].codec, &mut self.controladores[i]);
            let e = &self.entradas[ei];
            if let (Some(et), Some(w)) = (e.etiqueta_aviso, codec.widget(e.ruta.pin))
                && let Err(f) = ruta::armar_aviso(ctl, codec.direccion, w, et)
            {
                notas.push(format!("{}: no se pudo volver a pedir el aviso de presencia: {}", e.nombre, f));
            }
            if e.armada.is_ok() && e.conexion != conexion::DESCONECTADA {
                if let Err(f) = ruta::preparar_entrada(ctl, codec, &e.ruta) {
                    let t = format!("{}: no se pudo volver a armar la ruta de entrada: {}", e.nombre, f);
                    notas.push(t);
                    self.entradas[ei].armada = Err(f.to_string());
                }
            }
        }
    }

    /// Vuelve a programar cada flujo del controlador `i` y arranca los que
    /// corrían. Un flujo que no se puede reponer queda detenido con su avería.
    fn reponer_flujos(&mut self, i: usize, notas: &mut Vec<String>) {
        for fi in 0..self.flujos.len() {
            if self.flujos[fi].ctl != i {
                continue;
            }
            let id = self.flujos[fi].id;
            let estaba = {
                let h = &self.flujos[fi].hw;
                h.corriendo || h.pausado || h.interrumpido
            };
            match self.reponer_flujo(fi) {
                Ok(()) => {
                    let f = &mut self.flujos[fi];
                    f.hw.pausado = false;
                    f.hw.interrumpido = false;
                    f.hw.realinear();
                    if estaba && f.hw.averia.is_none() {
                        f.hw.iniciar(&mut self.controladores[i]);
                        notas.push(format!("flujo {}: vuelto a programar y arrancado", id));
                    } else {
                        notas.push(format!("flujo {}: vuelto a programar", id));
                    }
                }
                Err(f) => {
                    let texto = format!("flujo {}: no se pudo volver a programar al reanudar: {}", id, f);
                    notas.push(texto);
                    let h = &mut self.flujos[fi].hw;
                    h.pausado = false;
                    h.interrumpido = false;
                    h.corriendo = false;
                    h.averia = Some(f.en("al reanudar"));
                }
            }
        }
    }

    /// El descriptor de flujo y el conversor del flujo `fi`, como al abrirlo.
    fn reponer_flujo(&mut self, fi: usize) -> Result<(), Fallo> {
        let (ci, si, fmt, etiqueta) = {
            let f = &self.flujos[fi];
            (f.ctl, f.salida, f.hw.formato, f.hw.etiqueta)
        };
        let (cd, pin, conv, tipo) = {
            let s = &self.salidas[si];
            (s.codec, s.pin, s.ruta.conversor, s.tipo)
        };
        let canales = u32::from(fmt & 0xf) + 1;
        let es_hdmi = tipo == tipo_salida::HDMI || tipo == tipo_salida::DISPLAYPORT;
        let digital = self.codecs[cd].codec.widget(conv).is_some_and(|w| w.es_digital());
        let d = self.codecs[cd].codec.direccion;
        let ctl = &mut self.controladores[ci];
        self.flujos[fi].hw.reprogramar(ctl)?;
        ctl.v12(d, conv, V_FIJAR_POTENCIA, 0)?;
        ctl.v4(d, conv, V4_FIJAR_FORMATO, u32::from(fmt))?;
        ctl.v12(d, conv, V_FIJAR_FLUJO_CANAL, u32::from(etiqueta) << 4)?;
        if digital {
            ctl.v12(d, conv, V_FIJAR_DIGITAL1, 0x01)?;
        }
        if es_hdmi {
            hdmi::configurar_audio(ctl, d, pin, conv, canales).map_err(|f| f.en("configurar el audio HDMI/DP"))?;
        }
        let lf = ctl.v12(d, conv, V_LEER_FLUJO_CANAL, 0)? & 0xff;
        let ff = ctl.v4(d, conv, V4_LEER_FORMATO, 0)? & 0xffff;
        if lf != u32::from(etiqueta) << 4 || ff != u32::from(fmt) {
            return Err(Fallo::hardware(format!(
                "el conversor {:#04x} no guardó lo escrito: flujo y canal {:#04x} (se escribió {:#04x}), formato {:#06x} (se escribió {:#06x})",
                conv,
                lf,
                u32::from(etiqueta) << 4,
                ff,
                fmt
            )));
        }
        Ok(())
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
