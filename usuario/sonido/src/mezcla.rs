//! La mezcla: cada salida con flujos abiertos tiene un flujo del controlador
//! en el formato del aparato, y en él se suman los flujos de los clientes,
//! cada uno convertido (bits, canales, frecuencia) y con su volumen.
//!
//! La mezcla va unos 60 ms por delante del DMA. Mientras le queden más de 20,
//! espera a los clientes que van atrasados; por debajo, les pone silencio y lo
//! cuenta como un vacío. La posición que ve cada cliente se anota bloque a
//! bloque: hasta dónde del anillo llega lo que ya se le tomó.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Error;
use nv::tiempo::{Duracion, Instante};
use sonido::{FRECUENCIAS, FormatoPcm, MAX_BYTES_ESCRITURA, PREDETERMINADA, PROFUNDIDADES, tipo_salida};

use crate::amd;
use crate::conversion::{Convertidor, codificar, ganancia, saturar};
use crate::fallo::Fallo;
use crate::flujo::{FlujoHw, formato_hda};
use crate::hdmi;
use crate::registros::*;
use crate::ruta;
use crate::servicio::Servicio;

/// Cuánto va la mezcla por delante del DMA.
const LATENCIA_MS: u64 = 60;
/// Por debajo de esto ya no se espera a un cliente atrasado.
const MINIMO_MS: u64 = 20;
/// Lo que junta un flujo antes de empezar a sonar (o de volver tras un vacío).
const PREPARAR_MS: u64 = 20;
/// Sin nada que sonar este tiempo, el DMA se detiene.
const OCIOSA_MS: u64 = 500;
/// Lo que el FIFO del controlador todavía tiene cuando la posición pasa.
const MARGEN_FIFO_MS: u64 = 5;
/// Lo que se guarda de cada cliente sin mezclar.
const COLA_MS: u64 = 200;

pub struct Mezcla {
    pub salida: usize,
    pub ctl: usize,
    pub hw: FlujoHw,
    /// El formato del aparato.
    pub formato: FormatoPcm,
    ociosa_desde: Option<Instante>,
}

/// Un flujo de salida de un cliente.
pub struct FlujoSrv {
    pub id: u32,
    /// Clave de la conexión que lo abrió.
    pub dueno: u64,
    /// `PREDETERMINADA` o la salida pedida.
    pub destino: u32,
    /// La salida en la que suena ahora.
    pub salida: usize,
    pub formato: FormatoPcm,
    cola: VecDeque<u8>,
    pub capacidad: usize,
    conversor: Option<Convertidor>,
    pub volumen: u32,
    ganancia: i64,
    pub aceptados: u64,
    pub reproducidos: u64,
    /// (posición absoluta del anillo, bytes del cliente tomados hasta ahí).
    marcas: VecDeque<(u64, u64)>,
    pub vacios: u64,
    arrancado: bool,
    pub drenando: bool,
    /// Por qué dejó de poder sonar; se repite en cada petición hasta cerrarlo.
    pub averia: Option<Fallo>,
}

impl FlujoSrv {
    pub fn nuevo(id: u32, dueno: u64, destino: u32, salida: usize, formato: FormatoPcm) -> FlujoSrv {
        let cuadro = formato.bytes_cuadro();
        let guardar = (u64::from(formato.frecuencia) * COLA_MS / 1000) as usize * cuadro;
        let capacidad = guardar.max(MAX_BYTES_ESCRITURA) / cuadro * cuadro;
        FlujoSrv {
            id,
            dueno,
            destino,
            salida,
            formato,
            cola: VecDeque::with_capacity(capacidad),
            capacidad,
            conversor: None,
            volumen: 100,
            ganancia: ganancia(100),
            aceptados: 0,
            reproducidos: 0,
            marcas: VecDeque::new(),
            vacios: 0,
            arrancado: false,
            drenando: false,
            averia: None,
        }
    }

    fn tomados(&self) -> u64 {
        self.aceptados - self.cola.len() as u64
    }

    pub fn libres(&self) -> usize {
        (self.capacidad - self.cola.len()) / self.formato.bytes_cuadro() * self.formato.bytes_cuadro()
    }

    /// Guarda cuantos cuadros enteros quepan; devuelve los bytes aceptados.
    pub fn escribir(&mut self, datos: &[u8]) -> usize {
        let cuadro = self.formato.bytes_cuadro();
        let n = datos.len().min(self.libres()) / cuadro * cuadro;
        if n > 0 {
            if self.drenando {
                self.drenando = false;
                if let Some(c) = &mut self.conversor {
                    c.seguir();
                }
            }
            self.cola.extend(&datos[..n]);
            self.aceptados += n as u64;
        }
        n
    }

    pub fn fijar_volumen(&mut self, volumen: u32) {
        self.volumen = volumen.min(100);
        self.ganancia = ganancia(self.volumen);
    }

    /// Ya sonó todo lo que se aceptó antes de vaciar.
    pub fn terminado(&self) -> bool {
        self.drenando && self.marcas.is_empty() && self.conversor.as_ref().is_some_and(|c| c.agotado(self.cola.len()))
    }

    /// Pasa a otra mezcla: lo que estaba en el anillo anterior se da por sonado.
    fn cambiar_de_mezcla(&mut self, salida: usize, conversor: Convertidor) {
        self.salida = salida;
        self.conversor = Some(conversor);
        self.marcas.clear();
        self.reproducidos = self.tomados();
        self.arrancado = false;
    }

    fn disponibles(&self) -> usize {
        self.conversor.as_ref().map_or(0, |c| c.disponibles(self.cola.len()))
    }

    /// Tiene con qué entrar a la mezcla.
    fn listo(&self, preparar: usize) -> bool {
        let Some(c) = &self.conversor else { return false };
        if self.drenando {
            return !c.agotado(self.cola.len());
        }
        self.arrancado || self.disponibles() >= preparar
    }
}

/// La primera frecuencia de `FRECUENCIAS` de la máscara que cumple `condicion`.
fn frecuencia_en(mascara: u32, condicion: impl Fn(u32) -> bool) -> Option<u32> {
    FRECUENCIAS.iter().enumerate().find(|&(i, &f)| mascara & (1 << i) != 0 && condicion(f)).map(|(_, &f)| f)
}

/// La frecuencia del aparato para un cliente a `pedida`: la misma si se puede;
/// si no, la siguiente mayor, y si no hay, la mayor de las que haya.
pub fn elegir_frecuencia(mascara: u32, pedida: u32) -> Option<u32> {
    frecuencia_en(mascara, |f| f == pedida)
        .or_else(|| frecuencia_en(mascara, |f| f > pedida))
        .or_else(|| FRECUENCIAS.iter().enumerate().rev().find(|&(i, _)| mascara & (1 << i) != 0).map(|(_, &f)| f))
}

/// La profundidad del aparato: la mayor precisión que acepte.
pub fn elegir_bits(mascara: u32) -> Option<u32> {
    [24u32, 32, 20, 16, 8]
        .into_iter()
        .find(|b| PROFUNDIDADES.iter().position(|p| p == b).is_some_and(|i| mascara & (1 << i) != 0))
}

impl Servicio {
    pub fn mezcla_de(&self, salida: usize) -> Option<usize> {
        self.mezclas.iter().position(|m| m.salida == salida)
    }

    pub fn es_hdmi(&self, salida: usize) -> bool {
        matches!(self.salidas[salida].tipo, tipo_salida::HDMI | tipo_salida::DISPLAYPORT)
    }

    /// El formato en el que se abre el aparato de una salida para un cliente
    /// que pide `pedido`.
    fn formato_de_aparato(&self, si: usize, pedido: FormatoPcm) -> Result<FormatoPcm, Fallo> {
        let s = &self.salidas[si];
        let caps = self.capacidades(s);
        let sin = |que: &str| {
            Fallo::nuevo(
                Error::NoSoportado,
                format!(
                    "la salida «{}» no tiene {} que sirva (canales {}, frecuencias {:#05x}, profundidades {:#04x}){}{}",
                    s.nombre,
                    que,
                    caps.canales,
                    caps.frecuencias,
                    caps.profundidades,
                    if s.aviso.is_empty() { "" } else { ": " },
                    s.aviso
                ),
            )
        };
        let bits = elegir_bits(caps.profundidades).ok_or_else(|| sin("profundidad"))?;
        if !self.es_hdmi(si) {
            let canales = caps.canales.min(2);
            let frecuencia = elegir_frecuencia(caps.frecuencias, pedido.frecuencia).ok_or_else(|| sin("frecuencia"))?;
            return Ok(FormatoPcm { frecuencia, bits, canales });
        }
        let eld = s.eld.as_ref().ok_or_else(|| sin("monitor"))?;
        let mas = match pedido.canales {
            0..=2 => [2, 2, 2],
            3..=6 => [6, 2, 2],
            _ => [8, 6, 2],
        };
        let canales = mas
            .into_iter()
            .find(|&c| c <= caps.canales && eld.frecuencias(c) & caps.frecuencias != 0)
            .ok_or_else(|| sin("cantidad de canales"))?;
        let mascara = eld.frecuencias(canales) & caps.frecuencias;
        // Las de la familia básica tal como vienen; las demás, a 48 kHz (las
        // más altas piden multiplicar N en la gráfica).
        let frecuencia = frecuencia_en(mascara, |f| f == pedido.frecuencia && f <= 48000)
            .or_else(|| frecuencia_en(mascara, |f| f == 48000))
            .or_else(|| elegir_frecuencia(mascara, pedido.frecuencia))
            .ok_or_else(|| sin("frecuencia"))?;
        Ok(FormatoPcm { frecuencia, bits, canales })
    }

    /// Deja el conversor (y, en HDMI/DP, el pin) listos para el flujo
    /// `etiqueta` en el formato dado, y comprueba que lo guardó.
    pub fn configurar_salida(&mut self, si: usize, formato: FormatoPcm, etiqueta: u8) -> Result<(), Fallo> {
        let (ci, cd, pin, conv, hdmi_dp) = {
            let s = &self.salidas[si];
            (s.ctl, s.codec, s.pin, s.ruta.conversor, self.es_hdmi(si))
        };
        let dp = self.salidas[si].eld.as_ref().is_some_and(|e| e.conexion == 1) || self.salidas[si].tipo == tipo_salida::DISPLAYPORT;
        let codec = &self.codecs[cd].codec;
        let d = codec.direccion;
        let digital = codec.widget(conv).is_some_and(|w| w.es_digital());
        let fmt = formato_hda(formato.frecuencia, formato.bits, formato.canales).ok_or_else(|| {
            Fallo::nuevo(Error::NoSoportado, format!("{} Hz, {} bits, {} canales no tienen formato HDA", formato.frecuencia, formato.bits, formato.canales))
        })?;
        let ctl = &mut self.controladores[ci];
        let en = |f: Fallo| f.en(&format!("configurar el conversor {:#04x} del códec {}", conv, d));
        ctl.v12(d, conv, V_FIJAR_POTENCIA, 0).map_err(en)?;
        ctl.v4(d, conv, V4_FIJAR_FORMATO, u32::from(fmt)).map_err(en)?;
        ctl.v12(d, conv, V_FIJAR_FLUJO_CANAL, u32::from(etiqueta) << 4).map_err(en)?;
        if digital {
            ctl.v12(d, conv, V_FIJAR_DIGITAL1, 0x01).map_err(en)?;
        }
        if hdmi_dp {
            let ca = hdmi::asignacion(formato.canales).ok_or_else(|| {
                Fallo::nuevo(Error::NoSoportado, format!("HDMI/DP: {} canales no tienen asignación de canales", formato.canales))
            })?;
            if amd::es_amd(codec) {
                amd::configurar_audio(ctl, codec, pin, conv, formato.canales, ca).map_err(|f| en(f.en("audio HDMI/DP de AMD")))?;
            } else {
                hdmi::configurar_audio(ctl, d, pin, conv, formato.canales, dp).map_err(|f| en(f.en("audio HDMI/DP")))?;
            }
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

    /// La mezcla de la salida `si`, armándola si no la tiene.
    fn asegurar_mezcla(&mut self, si: usize, pedido: FormatoPcm) -> Result<usize, Fallo> {
        if let Some(i) = self.mezcla_de(si) {
            return Ok(i);
        }
        let (ci, cd, conv, volumen, silencio) = {
            let s = &self.salidas[si];
            (s.ctl, s.codec, s.ruta.conversor, s.volumen, s.silencio)
        };
        if !self.salidas[si].utilizable {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("la salida «{}» no se puede usar: {}", self.salidas[si].nombre, self.salidas[si].aviso)));
        }
        if let Some(otra) = self.mezclas.iter().find(|m| {
            let o = &self.salidas[m.salida];
            o.ctl == ci && o.codec == cd && o.ruta.conversor == conv
        }) {
            return Err(Fallo::nuevo(
                Error::Ocupado,
                format!("el conversor {:#04x} de la salida «{}» lo está usando la salida «{}»", conv, self.salidas[si].nombre, self.salidas[otra.salida].nombre),
            ));
        }
        let formato = self.formato_de_aparato(si, pedido)?;
        let ctl_ref = &self.controladores[ci];
        let sd = (ctl_ref.iss..ctl_ref.iss + ctl_ref.oss)
            .find(|n| !self.mezclas.iter().any(|m| m.ctl == ci && m.hw.sd == *n))
            .ok_or_else(|| Fallo::nuevo(Error::SinRecursos, format!("el controlador {} tiene {} flujos de salida y todos están en uso", ctl_ref.nombre, ctl_ref.oss)))?;
        let codec = &self.codecs[cd].codec;
        let ctl = &mut self.controladores[ci];
        let db = ruta::preparar_salida(ctl, codec, &self.salidas[si].ruta, volumen, silencio).map_err(|f| f.en("armar la ruta de salida"))?;
        let fmt = formato_hda(formato.frecuencia, formato.bits, formato.canales).ok_or_else(|| {
            Fallo::nuevo(Error::NoSoportado, format!("{} Hz, {} bits, {} canales no tienen formato HDA", formato.frecuencia, formato.bits, formato.canales))
        })?;
        let cuadro = formato.bytes_cuadro();
        let bps = u64::from(formato.frecuencia) * cuadro as u64;
        let mut hw = FlujoHw::armar(ctl, sd, fmt, cuadro, bps, false).map_err(|f| f.en("armar el flujo"))?;
        if let Err(f) = self.configurar_salida(si, formato, hw.etiqueta) {
            hw.soltar(&mut self.controladores[ci]);
            return Err(f);
        }
        let s = &mut self.salidas[si];
        s.preparada = true;
        s.decimas_db = db;
        self.mezclas.push(Mezcla { salida: si, ctl: ci, hw, formato, ociosa_desde: None });
        Ok(self.mezclas.len() - 1)
    }

    /// Pone el flujo `fi` en la mezcla de la salida `si`.
    pub fn enganchar(&mut self, fi: usize, si: usize) -> Result<(), Fallo> {
        let pedido = self.flujos[fi].formato;
        let mi = self.asegurar_mezcla(si, pedido)?;
        let dev = self.mezclas[mi].formato;
        let conversor = Convertidor::nuevo(pedido, dev.frecuencia, dev.canales, self.es_hdmi(si));
        self.flujos[fi].cambiar_de_mezcla(si, conversor);
        Ok(())
    }

    /// Detiene la mezcla `mi` y deja libre su conversor.
    pub fn soltar_mezcla(&mut self, mi: usize) -> Result<(), Fallo> {
        let mut m = self.mezclas.remove(mi);
        m.hw.soltar(&mut self.controladores[m.ctl]);
        let s = &self.salidas[m.salida];
        let codec = &self.codecs[s.codec].codec;
        let ctl = &mut self.controladores[m.ctl];
        let mut errores = Vec::new();
        if let Err(e) = ctl.v12(codec.direccion, s.ruta.conversor, V_FIJAR_FLUJO_CANAL, 0) {
            errores.push(e.texto);
        }
        if matches!(s.tipo, tipo_salida::HDMI | tipo_salida::DISPLAYPORT)
            && !amd::es_amd(codec)
            && let Err(e) = hdmi::apagar_audio(ctl, codec.direccion, s.pin)
        {
            errores.push(e.texto);
        }
        if errores.is_empty() { Ok(()) } else { Err(Fallo::hardware(errores.join("; ")).en("cerrar la mezcla")) }
    }

    /// Suelta las mezclas en las que ya no queda ningún flujo.
    pub fn soltar_mezclas_vacias(&mut self) -> Result<(), Fallo> {
        let mut resultado = Ok(());
        let mut i = 0;
        while i < self.mezclas.len() {
            let salida = self.mezclas[i].salida;
            if self.flujos.iter().any(|f| f.salida == salida && f.averia.is_none()) {
                i += 1;
            } else {
                resultado = resultado.and(self.soltar_mezcla(i));
            }
        }
        resultado
    }

    /// La mezcla `mi` ya no puede sonar: sus flujos quedan con la causa.
    pub fn averiar_mezcla(&mut self, mi: usize, a: Fallo) {
        let salida = self.mezclas[mi].salida;
        for f in self.flujos.iter_mut().filter(|f| f.salida == salida && f.averia.is_none()) {
            f.averia = Some(a.clone());
        }
        if let Err(e) = self.soltar_mezcla(mi) {
            self.anotar_fallo(format!("tras una avería: {}", e));
        }
    }

    /// Avanza la mezcla `mi`: posición de cada flujo, mezcla de lo que falte
    /// hasta la latencia, arranque o parada del DMA.
    pub fn mezclar(&mut self, mi: usize) {
        let m = &mut self.mezclas[mi];
        let ctl = &mut self.controladores[m.ctl];
        m.hw.actualizar(ctl);
        if let Some(a) = m.hw.averia.take() {
            let a = self.averia_con_contexto(mi, a);
            self.averiar_mezcla(mi, a);
            return;
        }
        if m.hw.interrumpido || m.hw.pausado {
            return;
        }
        let salida = m.salida;
        let formato = m.formato;
        let cuadro = formato.bytes_cuadro();
        let cuadros_en = |ms: u64| (u64::from(formato.frecuencia) * ms / 1000) as usize;
        let margen = (cuadros_en(MARGEN_FIFO_MS) * cuadro) as u64;
        let preparar = cuadros_en(PREPARAR_MS);
        for f in self.flujos.iter_mut().filter(|f| f.salida == salida && f.averia.is_none()) {
            while let Some(&(fin, tomados)) = f.marcas.front() {
                if fin + margen > m.hw.reproducidos {
                    break;
                }
                f.reproducidos = tomados;
                f.marcas.pop_front();
            }
            if f.terminado() {
                f.reproducidos = f.aceptados;
            }
        }
        let pendientes = (m.hw.pendientes() as usize) / cuadro;
        let mut hacen_falta = cuadros_en(LATENCIA_MS).saturating_sub(pendientes).min(m.hw.libres() / cuadro);
        let mut alguno = false;
        let espera = !m.hw.corriendo || pendientes >= cuadros_en(MINIMO_MS);
        for f in self.flujos.iter().filter(|f| f.salida == salida && f.averia.is_none()) {
            if !f.listo(preparar) {
                continue;
            }
            alguno = true;
            if espera && !f.drenando {
                hacen_falta = hacen_falta.min(f.disponibles());
            }
        }
        let sonando = alguno || self.flujos.iter().any(|f| f.salida == salida && !f.marcas.is_empty());
        let ahora = Instante::ahora();
        if sonando {
            m.ociosa_desde = None;
        } else {
            let desde = *m.ociosa_desde.get_or_insert(ahora);
            if m.hw.corriendo && ahora.duracion_desde(desde) >= Duracion::desde_ms(OCIOSA_MS) {
                m.hw.detener(ctl);
            }
        }
        if !m.hw.corriendo && !alguno {
            return;
        }
        if hacen_falta == 0 {
            return;
        }
        let canales = formato.canales as usize;
        let mut suma = vec![0i64; hacen_falta * canales];
        let mut propias: Vec<i32> = Vec::with_capacity(hacen_falta * canales);
        let escritos = m.hw.escritos();
        for f in self.flujos.iter_mut().filter(|f| f.salida == salida && f.averia.is_none()) {
            if !f.listo(preparar) {
                continue;
            }
            f.arrancado = true;
            propias.clear();
            let Some(conversor) = &mut f.conversor else { continue };
            let n = conversor.producir(&mut f.cola, hacen_falta, f.drenando, &mut propias);
            for (a, &v) in suma.iter_mut().zip(propias.iter()) {
                *a += (i64::from(v) * f.ganancia) >> 16;
            }
            if n > 0 {
                let tomados = f.aceptados - f.cola.len() as u64;
                f.marcas.push_back((escritos + (n * cuadro) as u64, tomados));
            }
            if n < hacen_falta && !f.drenando {
                f.vacios += 1;
                f.arrancado = false;
            }
        }
        let mut bytes = Vec::with_capacity(hacen_falta * cuadro);
        for v in suma {
            codificar(formato.bits, saturar(v), &mut bytes);
        }
        m.hw.escribir(&bytes);
        if !m.hw.corriendo {
            m.hw.iniciar(ctl);
        }
    }

    /// Abre un flujo en la salida pedida (o en la predeterminada).
    pub fn abrir_flujo(&mut self, dueno: u64, destino: u32, formato: FormatoPcm) -> Result<(u32, usize), Fallo> {
        validar(formato)?;
        let si = if destino == PREDETERMINADA {
            self.predeterminada.ok_or_else(|| Fallo::nuevo(Error::NoSoportado, "no hay ninguna salida utilizable"))?
        } else {
            let si = destino as usize;
            if si >= self.salidas.len() {
                return Err(Fallo::nuevo(Error::NoEncontrado, format!("no hay salida {}", destino)));
            }
            si
        };
        let id = self.siguiente_flujo;
        self.flujos.push(FlujoSrv::nuevo(id, dueno, destino, si, formato));
        let fi = self.flujos.len() - 1;
        if let Err(f) = self.enganchar(fi, si) {
            self.flujos.pop();
            return Err(f);
        }
        self.siguiente_flujo += 1;
        Ok((id, self.flujos[fi].capacidad))
    }

    /// Cambia a otra salida los flujos que siguen a la predeterminada.
    pub fn seguir_predeterminada(&mut self) {
        let Some(nueva) = self.predeterminada else { return };
        // Primero se sueltan de la anterior (y con ella su conversor, que la
        // nueva puede compartir); después se enganchan. Un flujo averiado en
        // la anterior revive en la nueva.
        let mut mudados = Vec::new();
        for (fi, f) in self.flujos.iter_mut().enumerate() {
            if f.destino == PREDETERMINADA && (f.salida != nueva || f.averia.is_some()) {
                f.salida = usize::MAX;
                f.averia = None;
                mudados.push(fi);
            }
        }
        if let Err(e) = self.soltar_mezclas_vacias() {
            self.anotar_fallo(format!("al cambiar de salida: {}", e));
        }
        for fi in mudados {
            if let Err(e) = self.enganchar(fi, nueva) {
                self.flujos[fi].averia = Some(e.en("cambiar a la salida predeterminada"));
            }
        }
    }
}

/// Un formato que un cliente puede pedir (la conversión hace el resto).
pub fn validar(f: FormatoPcm) -> Result<(), Fallo> {
    if !(4000..=384_000).contains(&f.frecuencia) || ![8, 16, 20, 24, 32].contains(&f.bits) || !(1..=16).contains(&f.canales) {
        return Err(Fallo::nuevo(
            Error::ArgumentoInvalido,
            format!("formato imposible: {} Hz, {} bits, {} canales (de 4 a 384 kHz; 8, 16, 20, 24 o 32 bits; 1 a 16 canales)", f.frecuencia, f.bits, f.canales),
        ));
    }
    Ok(())
}

