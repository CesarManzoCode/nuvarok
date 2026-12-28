//! El controlador como tarjeta de la familia `sonido`: sus códecs, sus flujos y
//! su energía.
//!
//! - **Al dormir** los flujos que corren se detienen (`RUN` = 0, quedan
//!   `pausado`).
//! - **Al despertar**, si conserva lo que se le programó (`GCTL.CRST`, CORB y
//!   RIRB en la memoria de DMA propia y encendidos, interrupciones) solo pide
//!   otra interrupción. Si el firmware lo reinició, se vuelve a tomar (bus
//!   maestro, CRST, CORB y RIRB, interrupción, prueba de verbos); cuando los
//!   códecs ya repusieron lo suyo, `reprogramar` deja entrar las interrupciones
//!   y vuelve a programar cada flujo. `continuar` arranca los que corrían.
//!
//! Al arrancar, las interrupciones entran cuando el servicio ya recorrió los
//! códecs (`unidos`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;

use biblioteca as nv;
use codec_hda::verbos::formato_hda;
use codec_hda::{CodecGenerico, hardware};
use controlador::familias::Comun;
use controlador::familias::sonido::{
    CodecSonido, Destino, Enlace, EnlaceDigital, FlujoAbierto, Hijo, Novedad, PedidoFlujo, Posicion, Reanudacion,
    Sentido, TarjetaSonido,
};
use controlador::reglas::Identidad;
use controlador::{AparatoModulo, Avisos, Causa, Contexto, Fallo};
use nv::Error;
use nv::interfaz::Paquete;
use nv::sinc::Mutex;

use crate::codecs::{self, DIRECCIONES, identificar};
use crate::controlador_hda::{AVISO_IRQ, Controlador};
use crate::enlace;
use crate::flujo::FlujoHw;
use crate::registros::{CORBCTL, GCTL, INTCTL, RIRBCTL};

struct Flujo {
    hw: FlujoHw,
    /// Corría al dormir: `continuar` lo vuelve a arrancar.
    corria: bool,
}

const INTEL: u16 = 0x8086;
/// Los controladores de HD Audio de la pantalla de Haswell y Broadwell: su
/// reloj de enlace (BCLK de 24 MHz) sale del reloj de la pantalla.
const DE_PANTALLA_HSW: [u16; 4] = [0x0a0c, 0x0c0c, 0x0d0c, 0x160c];
/// `EM4` (M) y `EM5` (N): BCLK = CDCLK × M / N.
const HSW_EM4: usize = 0x100c;
const HSW_EM5: usize = 0x1010;

fn reloj_del_enlace(ctl: &Controlador, cdclk_khz: u32) {
    if cdclk_khz == 0 || ctl.fabricante != INTEL || !DE_PANTALLA_HSW.contains(&ctl.dispositivo) {
        return;
    }
    let (m, n) = match cdclk_khz {
        337_500 => (16, 225),
        540_000 => (4, 90),
        675_000 => (8, 225),
        _ => (4, 75),
    };
    ctl.w16(HSW_EM4, m);
    ctl.w16(HSW_EM5, n);
}

pub struct Tarjeta {
    ctl: Arc<Mutex<Controlador>>,
    nombre: String,
    subsistema: (u16, u16),
    flujos: Vec<Flujo>,
    /// Los códecs que ya se publicaron como hijos.
    publicados: u16,
    /// Se volvió a tomar en el último `reanudar`.
    retomado: bool,
    /// Entre los códecs publicados hay uno de gráfica de Intel.
    codec_grafica: bool,
    /// El reloj de la pantalla que dio `video`; 0 si no lo dio.
    reloj_grafica_khz: u32,
    fallos: Vec<String>,
}

impl Tarjeta {
    pub fn nueva(contexto: Contexto) -> Result<Tarjeta, Fallo> {
        let Contexto { nombre, aparato, identidad, avisos, .. } = contexto;
        let v = identidad.valores;
        let mut ctl = Controlador::abrir(aparato.pci()?, &nombre, (v[0] as u16, v[1] as u16), avisos)?;
        ctl.probar_comandos();
        let mut fallos = Vec::new();
        if ctl.codecs == 0 {
            fallos.push(String::from("STATESTS = 0: ningún códec respondió al reinicio en 150 ms"));
        }
        Ok(Tarjeta {
            ctl: Arc::new(Mutex::new(ctl)),
            nombre,
            subsistema: (v[2] as u16, v[3] as u16),
            flujos: Vec::new(),
            publicados: 0,
            retomado: false,
            codec_grafica: false,
            reloj_grafica_khz: 0,
            fallos,
        })
    }

    fn posicion_de(&self, flujo: u32) -> Option<usize> {
        self.flujos.iter().position(|f| f.hw.sd == flujo as usize)
    }

    fn sin_flujo(flujo: u32) -> Fallo {
        Fallo::nuevo(Causa::Argumento, format!("el controlador no tiene abierto el flujo {}", flujo))
    }

    /// Lo que el controlador tenga pendiente, por su interrupción (`confirmar`)
    /// o por sondeo.
    fn atender_controlador(&mut self, confirmar: bool) -> Vec<Novedad> {
        let mut ctl = self.ctl.tomar();
        let a = ctl.atender();
        ctl.interrupciones += u64::from(confirmar);
        // Los códecs que aparezcan se recorren en `REVISAR`.
        ctl.codecs |= a.codecs;
        let mut novedades = Vec::new();
        if confirmar && let Some(irq) = &mut ctl.irq {
            irq.disparos += 1;
            if let Err(e) = irq.interrupcion.confirmar() {
                novedades.push(Novedad::Fallo(format!("InterrupcionConfirmar falló: {:?} ({})", e, e.nombre())));
            }
        }
        if ctl.codecs & !self.publicados != 0 && a.codecs != 0 {
            novedades.push(Novedad::Hijos);
        }
        for e in &a.errores {
            novedades.push(Novedad::Fallo(e.clone()));
        }
        let causa = a.errores.join("; ");
        for f in &mut self.flujos {
            let bit = 1u32.checked_shl(f.hw.sd as u32).unwrap_or(0);
            if a.flujos_con_error & bit != 0 && f.hw.averia.is_none() {
                f.hw.averia = Some(hardware(format!("el controlador marcó error en el flujo {}: {}", f.hw.sd, causa)));
            }
            if a.flujos & bit != 0 {
                novedades.push(Novedad::Flujo(f.hw.sd as u32));
            }
        }
        novedades
    }
}

impl Comun for Tarjeta {
    fn describir(&self) -> String {
        let c = self.ctl.tomar();
        let mut t = String::new();
        let _ = writeln!(
            t,
            "HDA {}.{}, GCAP {:#06x}: {} flujos de entrada, {} de salida, {} bidireccionales, DMA de 64 bits {}; BAR 0 de {} bytes",
            c.version.0, c.version.1, c.gcap, c.iss, c.oss, c.bss, if c.dma64 { "sí" } else { "no" }, c.bytes_registros
        );
        let _ = writeln!(
            t,
            "interrupción: {} ({} recibidas); {} verbos enviados por {}, {} sin respuesta; códecs presentes (STATESTS) {:#06x}",
            c.nombre_irq(),
            c.interrupciones,
            c.verbos,
            if c.inmediato { "comando inmediato" } else { "CORB y RIRB" },
            c.verbos_sin_respuesta,
            c.codecs
        );
        for n in &c.notas {
            let _ = writeln!(t, "nota: {}", n);
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.ctl.tomar().notas.clone()
    }

    fn ausente(&self) -> bool {
        self.ctl.tomar().r32(GCTL) == u32::MAX
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut ctl = self.ctl.tomar();
        let mut detenidos = 0;
        for f in &mut self.flujos {
            if !f.hw.corriendo {
                continue;
            }
            f.hw.actualizar(&mut ctl);
            f.hw.detener(&mut ctl);
            f.hw.pausado = true;
            detenidos += 1;
        }
        alloc::vec![format!("{} flujos detenidos", detenidos)]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut ctl = self.ctl.tomar();
        self.retomado = false;
        reloj_del_enlace(&ctl, self.reloj_grafica_khz);
        for f in &mut self.flujos {
            f.corria = f.hw.corriendo || f.hw.pausado || f.hw.interrumpido;
        }
        let Some(razon) = ctl.razon_para_retomar() else {
            // Conserva su configuración: solo la interrupción es nueva.
            ctl.renovar_interrupcion();
            let notas = alloc::vec![format!("interrupción nueva ({})", ctl.nombre_irq())];
            return Ok(Reanudacion { retomado: false, perdidas: 0, notas });
        };
        let mut notas = alloc::vec![format!("no conserva su configuración: {}", razon)];
        ctl.retomar().map_err(|f| f.en("volver a tomar el controlador"))?;
        notas.push(format!("reiniciado; CORB y RIRB otra vez; interrupción {}", ctl.nombre_irq()));
        self.retomado = true;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl TarjetaSonido for Tarjeta {
    fn hijos(&mut self) -> Vec<Hijo> {
        let presentes = self.ctl.tomar().codecs;
        let mut hijos = Vec::new();
        for direccion in (0..DIRECCIONES).filter(|d| presentes & (1 << d) != 0) {
            let (identificador, revision, subsistema) = identificar(&mut self.ctl.tomar(), direccion);
            self.codec_grafica |= identificador >> 16 == u32::from(INTEL);
            let aparato = enlace::Enlace {
                ctl: self.ctl.clone(),
                direccion,
                identificador,
                subsistema,
                subsistema_controlador: self.subsistema,
                revision,
            };
            hijos.push(Hijo {
                puerto: u32::from(direccion),
                identidad: Identidad::hda(identificador, subsistema, (revision & 0xffff) as u16),
                aparato: AparatoModulo::Hda(Box::new(aparato)),
            });
        }
        self.publicados = presentes;
        hijos
    }

    /// Los amplificadores de altavoces por I²C o SPI van cableados al I²S del
    /// códec analógico de la placa; las tarjetas solo de HDMI no tienen.
    fn puerto_para(&self, identidad: &Identidad) -> Option<u32> {
        if !codecs::es_amplificador(identidad) {
            return None;
        }
        codecs::analogico(&mut self.ctl.tomar()).map(u32::from)
    }

    fn codec_incluido(&mut self, hijo: Hijo, avisos: Avisos) -> Result<Box<dyn CodecSonido>, Fallo> {
        Ok(Box::new(CodecGenerico::nuevo(hijo.aparato.hda()?, avisos, &[])?))
    }

    fn revisar(&mut self) -> Result<Vec<Novedad>, Fallo> {
        let nuevos = self.ctl.tomar().codecs & !self.publicados != 0;
        Ok(if nuevos { alloc::vec![Novedad::Hijos] } else { Vec::new() })
    }

    /// Los controladores de Intel llevan el códec de la gráfica de Intel.
    fn falta_codec_grafica(&self) -> bool {
        !self.codec_grafica && self.ctl.tomar().fabricante == INTEL
    }

    fn enumerar_de_nuevo(&mut self) -> Result<(), Fallo> {
        if !self.flujos.is_empty() {
            return Err(Fallo::nuevo(Causa::Sistema(Error::Ocupado), "hay flujos abiertos en el controlador"));
        }
        self.retomado = false;
        self.ctl.tomar().retomar().map_err(|f| f.en("volver a enumerar los códecs"))?;
        self.retomado = true;
        Ok(())
    }

    fn fijar_reloj_grafica(&mut self, khz: u32) {
        self.reloj_grafica_khz = khz;
        reloj_del_enlace(&self.ctl.tomar(), khz);
    }

    fn tomar_fallos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.fallos)
    }

    fn oir_energia(&mut self, oye: bool) {
        self.ctl.tomar().oye_energia = oye;
    }

    fn abrir_flujo(&mut self, pedido: &PedidoFlujo) -> Result<FlujoAbierto, Fallo> {
        if !matches!(pedido.destino, Destino::Codec(_)) {
            return Err(Fallo::nuevo(Causa::Argumento, "el controlador de HD Audio no tiene puntos propios"));
        }
        let formato = pedido.formato;
        let fmt = formato_hda(formato.frecuencia, formato.bits, formato.canales).ok_or_else(|| {
            Fallo::nuevo(Causa::NoSoportado, format!("{} Hz, {} bits, {} canales no tienen formato HDA", formato.frecuencia, formato.bits, formato.canales))
        })?;
        let captura = pedido.sentido == Sentido::Entrada;
        let mut ctl = self.ctl.tomar();
        let (iss, oss, bss) = (ctl.iss, ctl.oss, ctl.bss);
        let libre = |n: &usize| !self.flujos.iter().any(|f| f.hw.sd == *n);
        let sd = if captura { (0..iss).chain(iss + oss..iss + oss + bss).find(libre) } else { (iss..iss + oss).find(libre) };
        let sd = sd.ok_or_else(|| {
            let (cuantos, cuales) = if captura { (iss + bss, "entrada") } else { (oss, "salida") };
            Fallo::nuevo(
                Causa::Sistema(Error::SinRecursos),
                format!("el controlador {} tiene {} flujos de {} y todos están en uso", self.nombre, cuantos, cuales),
            )
        })?;
        let cuadro = formato.bytes_cuadro();
        let bps = u64::from(formato.frecuencia) * cuadro as u64;
        let hw = FlujoHw::armar(&mut ctl, sd, fmt, cuadro, bps, captura)
            .map_err(|f| f.en(if captura { "armar el flujo de captura" } else { "armar el flujo" }))?;
        let enlace = Enlace { formato, digital: EnlaceDigital::Hda { etiqueta: hw.etiqueta } };
        self.flujos.push(Flujo { hw, corria: false });
        Ok(FlujoAbierto { flujo: sd as u32, enlace, adelanto_us: 0, latencia_us: 0 })
    }

    fn escribir(&mut self, flujo: u32, datos: &[u8]) -> usize {
        self.posicion_de(flujo).map_or(0, |i| self.flujos[i].hw.escribir(datos))
    }

    fn leer(&mut self, flujo: u32, destino: &mut Vec<u8>) -> u64 {
        self.posicion_de(flujo).map_or(0, |i| self.flujos[i].hw.leer_nuevo(destino))
    }

    fn iniciar(&mut self, flujo: u32) -> Result<(), Fallo> {
        let i = self.posicion_de(flujo).ok_or_else(|| Self::sin_flujo(flujo))?;
        let hw = &mut self.flujos[i].hw;
        if let Some(a) = &hw.averia {
            return Err(a.clone());
        }
        hw.iniciar(&mut self.ctl.tomar());
        Ok(())
    }

    fn detener(&mut self, flujo: u32) {
        if let Some(i) = self.posicion_de(flujo) {
            self.flujos[i].hw.detener(&mut self.ctl.tomar());
        }
    }

    fn avanzar(&mut self, flujo: u32) -> Result<Posicion, Fallo> {
        let i = self.posicion_de(flujo).ok_or_else(|| Self::sin_flujo(flujo))?;
        let hw = &mut self.flujos[i].hw;
        hw.actualizar(&mut self.ctl.tomar());
        if let Some(a) = &hw.averia {
            return Err(a.clone());
        }
        Ok(Posicion {
            reproducidos: hw.reproducidos,
            escritos: hw.escritos(),
            libres: hw.libres(),
            corriendo: hw.corriendo,
            en_espera: hw.interrumpido || hw.pausado,
            vacios: hw.vacios,
        })
    }

    fn cerrar_flujo(&mut self, flujo: u32) {
        if let Some(i) = self.posicion_de(flujo) {
            let mut f = self.flujos.remove(i);
            f.hw.soltar(&mut self.ctl.tomar());
        }
    }

    fn describir_flujo(&self, flujo: u32) -> String {
        let Some(i) = self.posicion_de(flujo) else { return String::new() };
        let hw = &self.flujos[i].hw;
        format!("{}; {} vacíos del anillo, {} bytes de silencio puesto", hw.descripcion(), hw.vacios, hw.silencio_insertado)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        if numero != AVISO_IRQ {
            return Vec::new();
        }
        self.atender_controlador(true)
    }

    fn necesita_sondeo(&self) -> bool {
        self.ctl.tomar().irq.is_none()
    }

    fn sondear(&mut self) -> Vec<Novedad> {
        self.atender_controlador(false)
    }

    fn unidos(&mut self) {
        self.ctl.tomar().habilitar_interrupciones();
    }

    fn reprogramar(&mut self) -> Vec<String> {
        let mut ctl = self.ctl.tomar();
        ctl.habilitar_interrupciones();
        let mut notas = Vec::new();
        for f in &mut self.flujos {
            f.hw.pausado = false;
            f.hw.interrumpido = false;
            if let Err(e) = f.hw.reprogramar(&mut ctl) {
                notas.push(format!("descriptor de flujo {}: no se pudo volver a programar: {}", f.hw.sd, e));
                f.hw.corriendo = false;
                f.hw.averia = Some(e.en("al reanudar"));
            }
        }
        notas
    }

    fn continuar(&mut self) -> Vec<String> {
        let mut ctl = self.ctl.tomar();
        // Si se volvió a tomar, ya las dejó entrar `reprogramar`.
        if !self.retomado {
            ctl.habilitar_interrupciones();
        }
        let mut notas = Vec::new();
        let mut arrancados = 0;
        for f in &mut self.flujos {
            let estaba = core::mem::take(&mut f.corria);
            f.hw.pausado = false;
            f.hw.interrumpido = false;
            if self.retomado {
                f.hw.realinear();
            }
            if !estaba {
                continue;
            }
            if f.hw.averia.is_none() {
                f.hw.iniciar(&mut ctl);
                arrancados += 1;
            } else {
                notas.push(format!("descriptor de flujo {}: no se arranca, tiene una avería pendiente", f.hw.sd));
            }
        }
        notas.push(format!("{} flujos vueltos a arrancar", arrancados));
        notas
    }
}

impl Drop for Tarjeta {
    /// Sin DMA ni interrupciones y con el bus maestro apagado antes de que se
    /// suelte la memoria.
    fn drop(&mut self) {
        let mut ctl = self.ctl.tomar();
        if ctl.r32(GCTL) == u32::MAX {
            return;
        }
        for f in &mut self.flujos {
            f.hw.soltar(&mut ctl);
        }
        ctl.w32(INTCTL, 0);
        ctl.w8(CORBCTL, 0);
        ctl.w8(RIRBCTL, 0);
        ctl.apagar_bus();
    }
}
