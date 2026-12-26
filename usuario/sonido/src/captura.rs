//! Captura: cada entrada con flujos abiertos tiene un flujo de entrada de su
//! tarjeta en el formato del conversor, y lo que trae se reparte a los
//! clientes, cada uno en su formato y con su volumen. Lo que un cliente no lee
//! a tiempo se pierde y se cuenta.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use controlador::familias::sonido::{Enlace, Sentido};
use nv::Error;
use sonido::{FormatoPcm, MAX_BYTES_LECTURA};

use biblioteca as nv;

use crate::conversion::{Convertidor, codificar, ganancia, saturar};
use crate::fallo::Fallo;
use crate::mezcla::{elegir_bits, elegir_frecuencia, elegir_modo, validar};
use crate::servicio::Servicio;

/// Lo que se guarda de cada cliente sin leer.
const COLA_MS: u64 = 1000;

pub struct MotorCaptura {
    pub entrada: usize,
    pub tarjeta: usize,
    pub codec: Option<usize>,
    pub punto: u32,
    pub flujo: u32,
    pub enlace: Enlace,
    pub formato: FormatoPcm,
    pub corriendo: bool,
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
    fn recibir(&mut self, bytes: &[u8], pisados: u64, propio: Option<i64>) {
        let mut entrada: VecDeque<u8> = bytes.iter().copied().collect();
        let mut muestras = Vec::new();
        self.conversor.producir(&mut entrada, usize::MAX, false, &mut muestras);
        let mut propios = Vec::with_capacity(muestras.len() * self.formato.bytes_muestra());
        for v in muestras {
            let v = (i64::from(v) * self.ganancia) >> 16;
            codificar(self.formato.bits, saturar(propio.map_or(v, |g| (v * g) >> 16)), &mut propios);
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

    /// El flujo de tarjeta que captura la entrada `ei`, armándolo si falta.
    fn asegurar_captura(&mut self, ei: usize, pedido: FormatoPcm) -> Result<usize, Fallo> {
        if let Some(i) = self.captura_de(ei) {
            return Ok(i);
        }
        let e = &self.entradas[ei];
        let (ci, codec, punto, volumen, recurso) = (e.tarjeta, e.codec, e.punto.id, e.volumen, e.punto.recurso);
        if let Some(recurso) = recurso
            && let Some(otra) = self.capturas.iter().find(|c| {
                let o = &self.entradas[c.entrada];
                o.tarjeta == ci && o.codec == codec && o.punto.recurso == Some(recurso)
            })
        {
            return Err(Fallo::nuevo(
                Error::Ocupado,
                format!("el conversor {:#04x} de la entrada «{}» lo está usando la entrada «{}»", recurso, e.nombre, self.entradas[otra.entrada].nombre),
            ));
        }
        let modos = self.modos_por_el_enlace(ci, codec, Sentido::Entrada, &e.punto.modos);
        let sin = |que: &str| {
            Fallo::nuevo(Error::NoSoportado, format!("la entrada «{}» no declara {} que sirva {}", e.nombre, que, e.punto.aviso))
        };
        let modo = elegir_modo(&modos, pedido.canales).ok_or_else(|| sin("formato"))?;
        let formato = FormatoPcm {
            frecuencia: elegir_frecuencia(modo.frecuencias, pedido.frecuencia).ok_or_else(|| sin("frecuencia"))?,
            bits: elegir_bits(modo.profundidades).ok_or_else(|| sin("profundidad"))?,
            canales: modo.canales,
        };
        let (abierto, _) = self.abrir_en_tarjeta(ci, codec, punto, volumen, false, Sentido::Entrada, formato)?;
        let arranque = match self.tarjetas[ci].mando_mut() {
            Some(t) => t.iniciar(abierto.flujo),
            None => Ok(()),
        };
        if let Err(f) = arranque {
            if let Err(c) = self.cerrar_en_tarjeta(ci, codec, punto, abierto.flujo, false) {
                self.anotar_fallo(format!("tras no arrancar la captura: {}", c));
            }
            return Err(Fallo::from(f).en("arrancar el flujo de captura"));
        }
        self.capturas.push(MotorCaptura {
            entrada: ei,
            tarjeta: ci,
            codec,
            punto,
            flujo: abierto.flujo,
            enlace: abierto.enlace,
            formato,
            corriendo: true,
        });
        // Armarla puede cambiar el estado de las entradas de su códec.
        self.refrescar(ci);
        Ok(self.capturas.len() - 1)
    }

    pub fn abrir_captura(&mut self, dueno: u64, entrada: u32, formato: FormatoPcm) -> Result<(u32, usize), Fallo> {
        validar(formato)?;
        let ei = entrada as usize;
        if self.entradas.get(ei).is_none_or(|e| e.retirada) {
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
        let m = self.capturas.remove(i);
        self.cerrar_en_tarjeta(m.tarjeta, m.codec, m.punto, m.flujo, false).map_err(|f| f.en("cerrar la captura"))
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
        let ci = m.tarjeta;
        let Some(tarjeta) = self.tarjetas[ci].mando_mut() else { return };
        let pos = match tarjeta.avanzar(m.flujo) {
            Ok(p) => p,
            Err(a) => {
                let a = Fallo::from(a).en(&format!("captura de «{}»", self.entradas[m.entrada].nombre));
                self.averiar_captura(i, a);
                self.comprobar_presencia(ci);
                return;
            }
        };
        m.corriendo = pos.corriendo;
        if !pos.corriendo || pos.en_espera {
            return;
        }
        let mut bytes = Vec::new();
        let pisados = tarjeta.leer(m.flujo, &mut bytes);
        if bytes.is_empty() && pisados == 0 {
            return;
        }
        // El volumen que el aparato no tiene se aplica aquí.
        let e = &self.entradas[m.entrada];
        let propio = e.punto.volumen_software.then(|| ganancia(e.volumen));
        let entrada = m.entrada;
        let dev = m.formato;
        for l in self.lectores.iter_mut().filter(|l| l.entrada == entrada && l.averia.is_none()) {
            // Lo pisado, contado en bytes del formato del cliente.
            let cuadros = pisados / dev.bytes_cuadro() as u64 * u64::from(l.formato.frecuencia) / u64::from(dev.frecuencia);
            l.recibir(&bytes, cuadros * l.formato.bytes_cuadro() as u64, propio);
        }
    }
}
