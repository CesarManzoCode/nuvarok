//! Captura: cada entrada con flujos abiertos tiene un flujo de entrada del
//! controlador en el formato del conversor, y lo que trae se reparte a los
//! clientes, cada uno en su formato y con su volumen. Lo que un cliente no lee
//! a tiempo se pierde y se cuenta.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Error;
use sonido::{FormatoPcm, MAX_BYTES_LECTURA};

use crate::conversion::{Convertidor, codificar, ganancia, saturar};
use crate::fallo::Fallo;
use crate::flujo::{FlujoHw, formato_hda};
use crate::mezcla::{elegir_bits, elegir_frecuencia, validar};
use crate::registros::*;
use crate::ruta;
use crate::servicio::Servicio;

/// Lo que se guarda de cada cliente sin leer.
const COLA_MS: u64 = 1000;

pub struct MotorCaptura {
    pub entrada: usize,
    pub ctl: usize,
    pub hw: FlujoHw,
    pub formato: FormatoPcm,
}

/// Un flujo de captura de un cliente.
pub struct LectorSrv {
    pub id: u32,
    pub dueno: u64,
    pub entrada: usize,
    pub formato: FormatoPcm,
    cola: VecDeque<u8>,
    pub capacidad: usize,
    conversor: Convertidor,
    pub volumen: u32,
    ganancia: i64,
    pub entregados: u64,
    pub capturados: u64,
    pub perdidos: u64,
    pub averia: Option<Fallo>,
}

impl LectorSrv {
    pub fn fijar_volumen(&mut self, volumen: u32) {
        self.volumen = volumen.min(100);
        self.ganancia = ganancia(self.volumen);
    }

    /// Saca hasta `maximo` bytes (cuadros enteros).
    pub fn leer(&mut self, maximo: usize) -> Vec<u8> {
        let cuadro = self.formato.bytes_cuadro();
        let n = self.cola.len().min(maximo).min(MAX_BYTES_LECTURA) / cuadro * cuadro;
        self.entregados += n as u64;
        self.cola.drain(..n).collect()
    }

    /// Recibe los bytes del aparato (y cuántos de los suyos se pisaron antes).
    fn recibir(&mut self, bytes: &[u8], pisados: u64) {
        let mut entrada: VecDeque<u8> = bytes.iter().copied().collect();
        let mut muestras = Vec::new();
        self.conversor.producir(&mut entrada, usize::MAX, false, &mut muestras);
        let mut propios = Vec::with_capacity(muestras.len() * self.formato.bytes_muestra());
        for v in muestras {
            codificar(self.formato.bits, saturar((i64::from(v) * self.ganancia) >> 16), &mut propios);
        }
        self.capturados += propios.len() as u64;
        self.perdidos += pisados;
        self.cola.extend(propios);
        let sobran = self.cola.len().saturating_sub(self.capacidad);
        if sobran > 0 {
            let cuadro = self.formato.bytes_cuadro();
            let n = sobran.div_ceil(cuadro) * cuadro;
            self.cola.drain(..n);
            self.perdidos += n as u64;
        }
    }
}

impl Servicio {
    pub fn captura_de(&self, entrada: usize) -> Option<usize> {
        self.capturas.iter().position(|c| c.entrada == entrada)
    }

    /// Deja el conversor de entrada listo para el flujo `etiqueta`.
    pub fn configurar_entrada(&mut self, ei: usize, formato: FormatoPcm, etiqueta: u8) -> Result<(), Fallo> {
        let (ci, cd, conv) = {
            let e = &self.entradas[ei];
            (e.ctl, e.codec, e.ruta.conversor)
        };
        let codec = &self.codecs[cd].codec;
        let d = codec.direccion;
        let digital = codec.widget(conv).is_some_and(|w| w.es_digital());
        let fmt = formato_hda(formato.frecuencia, formato.bits, formato.canales).ok_or_else(|| {
            Fallo::nuevo(Error::NoSoportado, format!("{} Hz, {} bits, {} canales no tienen formato HDA", formato.frecuencia, formato.bits, formato.canales))
        })?;
        let ctl = &mut self.controladores[ci];
        let en = |f: Fallo| f.en(&format!("configurar el conversor de entrada {:#04x} del códec {}", conv, d));
        ctl.v12(d, conv, V_FIJAR_POTENCIA, 0).map_err(en)?;
        ctl.v4(d, conv, V4_FIJAR_FORMATO, u32::from(fmt)).map_err(en)?;
        ctl.v12(d, conv, V_FIJAR_FLUJO_CANAL, u32::from(etiqueta) << 4).map_err(en)?;
        if digital {
            ctl.v12(d, conv, V_FIJAR_DIGITAL1, 0x01).map_err(en)?;
        }
        let lf = ctl.v12(d, conv, V_LEER_FLUJO_CANAL, 0).map_err(en)? & 0xff;
        let ff = ctl.v4(d, conv, V4_LEER_FORMATO, 0).map_err(en)? & 0xffff;
        if lf != u32::from(etiqueta) << 4 || ff != u32::from(fmt) {
            return Err(en(Fallo::hardware(format!(
                "no guardó lo escrito: flujo y canal {:#04x} (se escribió {:#04x}), formato {:#06x} (se escribió {:#06x})",
                lf,
                u32::from(etiqueta) << 4,
                ff,
                fmt
            ))));
        }
        Ok(())
    }

    /// El flujo del controlador que captura la entrada `ei`, armándolo si falta.
    fn asegurar_captura(&mut self, ei: usize, pedido: FormatoPcm) -> Result<usize, Fallo> {
        if let Some(i) = self.captura_de(ei) {
            return Ok(i);
        }
        let (ci, cd, conv, volumen) = {
            let e = &self.entradas[ei];
            (e.ctl, e.codec, e.ruta.conversor, e.volumen)
        };
        if let Some(otra) = self.capturas.iter().find(|c| {
            let o = &self.entradas[c.entrada];
            o.ctl == ci && o.codec == cd && o.ruta.conversor == conv
        }) {
            return Err(Fallo::nuevo(
                Error::Ocupado,
                format!("el conversor {:#04x} de la entrada «{}» lo está usando la entrada «{}»", conv, self.entradas[ei].nombre, self.entradas[otra.entrada].nombre),
            ));
        }
        let codec = &self.codecs[cd].codec;
        let w = codec.widget(conv).ok_or_else(|| Fallo::hardware(format!("el conversor {:#04x} no está en el códec", conv)))?;
        let caps = w.conversor.clone().unwrap_or_default();
        let formato = FormatoPcm {
            frecuencia: elegir_frecuencia(caps.frecuencias, pedido.frecuencia)
                .ok_or_else(|| Fallo::nuevo(Error::NoSoportado, format!("el conversor {:#04x} no declara frecuencias ({:#05x})", conv, caps.frecuencias)))?,
            bits: elegir_bits(caps.profundidades)
                .ok_or_else(|| Fallo::nuevo(Error::NoSoportado, format!("el conversor {:#04x} no declara profundidades ({:#04x})", conv, caps.profundidades)))?,
            canales: w.canales().min(2),
        };
        // Los de entrada primero; si no alcanzan, los bidireccionales (que
        // quedan en sentido de entrada).
        let c = &self.controladores[ci];
        let sd = (0..c.iss)
            .chain(c.iss + c.oss..c.iss + c.oss + c.bss)
            .find(|n| !self.capturas.iter().any(|m| m.ctl == ci && m.hw.sd == *n))
            .ok_or_else(|| Fallo::nuevo(Error::SinRecursos, format!("el controlador {} tiene {} flujos de entrada y {} bidireccionales y no queda ninguno", c.nombre, c.iss, c.bss)))?;
        let ctl = &mut self.controladores[ci];
        let codec = &self.codecs[cd].codec;
        ruta::preparar_entrada(ctl, codec, &self.entradas[ei].ruta).map_err(|f| f.en("armar la ruta de entrada"))?;
        ruta::aplicar_volumen_captura(ctl, codec, &self.entradas[ei].ruta, volumen).map_err(|f| f.en("fijar el volumen de captura"))?;
        self.entradas[ei].armada = Ok(());
        let fmt = formato_hda(formato.frecuencia, formato.bits, formato.canales)
            .ok_or_else(|| Fallo::nuevo(Error::NoSoportado, format!("{} Hz, {} bits no tienen formato HDA", formato.frecuencia, formato.bits)))?;
        let cuadro = formato.bytes_cuadro();
        let bps = u64::from(formato.frecuencia) * cuadro as u64;
        let mut hw = FlujoHw::armar(ctl, sd, fmt, cuadro, bps, true).map_err(|f| f.en("armar el flujo de captura"))?;
        if let Err(f) = self.configurar_entrada(ei, formato, hw.etiqueta) {
            hw.soltar(&mut self.controladores[ci]);
            return Err(f);
        }
        hw.iniciar(&mut self.controladores[ci]);
        self.capturas.push(MotorCaptura { entrada: ei, ctl: ci, hw, formato });
        Ok(self.capturas.len() - 1)
    }

    pub fn abrir_captura(&mut self, dueno: u64, entrada: u32, formato: FormatoPcm) -> Result<(u32, usize), Fallo> {
        validar(formato)?;
        let ei = entrada as usize;
        if ei >= self.entradas.len() {
            return Err(Fallo::nuevo(Error::NoEncontrado, format!("no hay entrada {}", entrada)));
        }
        let ci = self.asegurar_captura(ei, formato)?;
        let dev = self.capturas[ci].formato;
        let cuadro = formato.bytes_cuadro();
        let capacidad = ((u64::from(formato.frecuencia) * COLA_MS / 1000) as usize * cuadro).max(MAX_BYTES_LECTURA) / cuadro * cuadro;
        let id = self.siguiente_flujo;
        self.siguiente_flujo += 1;
        self.lectores.push(LectorSrv {
            id,
            dueno,
            entrada: ei,
            formato,
            cola: VecDeque::new(),
            capacidad,
            conversor: Convertidor::nuevo(dev, formato.frecuencia, formato.canales, false),
            volumen: 100,
            ganancia: ganancia(100),
            entregados: 0,
            capturados: 0,
            perdidos: 0,
            averia: None,
        });
        Ok((id, capacidad))
    }

    pub fn soltar_captura(&mut self, i: usize) -> Result<(), Fallo> {
        let mut m = self.capturas.remove(i);
        let ctl = &mut self.controladores[m.ctl];
        m.hw.soltar(ctl);
        let e = &self.entradas[m.entrada];
        let d = self.codecs[e.codec].codec.direccion;
        ctl.v12(d, e.ruta.conversor, V_FIJAR_FLUJO_CANAL, 0).map(|_| ()).map_err(|f| f.en("cerrar la captura"))
    }

    pub fn soltar_capturas_vacias(&mut self) -> Result<(), Fallo> {
        let mut resultado = Ok(());
        let mut i = 0;
        while i < self.capturas.len() {
            let entrada = self.capturas[i].entrada;
            if self.lectores.iter().any(|l| l.entrada == entrada && l.averia.is_none()) {
                i += 1;
            } else {
                resultado = resultado.and(self.soltar_captura(i));
            }
        }
        resultado
    }

    /// La captura `i` ya no puede seguir: sus flujos quedan con la causa.
    pub fn averiar_captura(&mut self, i: usize, a: Fallo) {
        let entrada = self.capturas[i].entrada;
        for l in self.lectores.iter_mut().filter(|l| l.entrada == entrada && l.averia.is_none()) {
            l.averia = Some(a.clone());
        }
        if let Err(e) = self.soltar_captura(i) {
            self.anotar_fallo(format!("tras una avería: {}", e));
        }
    }

    /// Reparte lo que la captura `i` haya traído.
    pub fn capturar(&mut self, i: usize) {
        let m = &mut self.capturas[i];
        let ctl = &mut self.controladores[m.ctl];
        m.hw.actualizar(ctl);
        if let Some(a) = m.hw.averia.take() {
            let a = a.en(&format!("captura de «{}»", self.entradas[m.entrada].nombre));
            self.averiar_captura(i, a);
            return;
        }
        if !m.hw.corriendo || m.hw.interrumpido {
            return;
        }
        let mut bytes = Vec::new();
        let pisados = m.hw.leer_nuevo(&mut bytes);
        if bytes.is_empty() && pisados == 0 {
            return;
        }
        let entrada = m.entrada;
        let dev = m.formato;
        for l in self.lectores.iter_mut().filter(|l| l.entrada == entrada && l.averia.is_none()) {
            // Lo pisado, contado en bytes del formato del cliente.
            let cuadros = pisados / dev.bytes_cuadro() as u64 * u64::from(l.formato.frecuencia) / u64::from(dev.frecuencia);
            l.recibir(&bytes, cuadros * l.formato.bytes_cuadro() as u64);
        }
    }
}
