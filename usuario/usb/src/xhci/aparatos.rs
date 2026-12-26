//! Las ranuras: contextos, direccionamiento, puntos que se abren y se cierran,
//! corrientes, y la retirada de un aparato.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use controlador::familias::usb::{DatosConcentrador, NuevoAparato, PuntoNuevo, TipoPunto, Tt, Velocidad, VelocidadEnlace};

use super::anillo::Anillo;
use super::rarezas::{Rareza, Rarezas};
use super::regs::{codigo, hcc1, hcc2, tipo_ep, trb};
use super::transferencias::Td;
use super::Xhci;
use crate::dma::{Bloque, PAGINA, PoolDma};
use crate::error::{Causa, ErrorUsb, R};

/// TRB de los anillos, por tipo de punto.
const TRB_CONTROL: usize = 64;
const TRB_INTERRUPCION: usize = 16;
const TRB_BULK: usize = 256;
const TRB_ISOCRONO: usize = 1024;
/// De cada corriente: caben una transferencia de `MAX_TRANSFERENCIA` y otra.
const TRB_CORRIENTE: usize = 128;
/// Corrientes por punto como mucho (con la 0, que no se usa, 32 anillos).
pub const MAX_CORRIENTES: u16 = 31;

/// Las corrientes de un punto.
pub struct Corrientes {
    tabla: Bloque,
    /// El de la corriente `n` está en `n - 1`.
    pub anillos: Vec<Anillo>,
}

impl Corrientes {
    fn nuevas(pool: &mut PoolDma, cuantas: u16) -> R<Corrientes> {
        let entradas = (usize::from(cuantas) + 1).next_power_of_two().max(4);
        let tabla = pool.reservar(entradas * 16, entradas * 16)?;
        let mut c = Corrientes { tabla, anillos: Vec::new() };
        for _ in 0..cuantas {
            match Anillo::nuevo(pool, TRB_CORRIENTE) {
                Ok(a) => c.anillos.push(a),
                Err(e) => {
                    c.liberar(pool);
                    return Err(e);
                }
            }
        }
        Ok(c)
    }

    /// Escribe el contexto de cada corriente, para que siga desde donde se
    /// escribe su anillo.
    fn escribir_tabla(&self) {
        for (k, a) in self.anillos.iter().enumerate() {
            self.tabla.escribir64((k + 1) * 16, a.deq_actual() | TIPO_CORRIENTE);
        }
    }

    /// `MaxPStreams`: la tabla tiene 2 elevado a esto más uno.
    fn exponente(&self) -> u32 {
        (self.anillos.len() + 1).next_power_of_two().max(4).trailing_zeros() - 1
    }

    fn liberar(self, pool: &mut PoolDma) {
        for a in self.anillos {
            a.liberar(pool);
        }
        pool.liberar(self.tabla);
    }
}

/// `SCT` de una corriente de la tabla principal, con su propio anillo.
pub const TIPO_CORRIENTE: u64 = 1 << 1;

/// Un punto con su anillo.
pub struct Punto {
    pub dci: u8,
    /// `bEndpointAddress` (0 para el de control).
    pub direccion: u8,
    pub tipo: TipoPunto,
    pub mps: u16,
    /// Con qué se abrió (`None` en el 0).
    pub nuevo: Option<PuntoNuevo>,
    pub anillo: Anillo,
    pub corrientes: Option<Corrientes>,
    pub tds: VecDeque<Td>,
    /// Un error lo detuvo: hasta `cancelar` no se le encola nada.
    pub detenido: bool,
    /// Lo paró `detener`: lo encolado espera a `continuar`.
    pub parado: bool,
    /// A qué interruptor van sus eventos.
    pub interruptor: u32,
    /// Los TRB del último trabajo que terminó antes de su último TRB: el
    /// controlador todavía puede avisar de ese.
    pub corto: Option<(usize, usize)>,
}

impl Punto {
    /// El anillo de una corriente (0 = el del punto).
    pub fn anillo_de(&self, corriente: u16) -> Option<&Anillo> {
        match (&self.corrientes, corriente) {
            (None, 0) => Some(&self.anillo),
            (Some(c), n) if n > 0 => c.anillos.get(usize::from(n) - 1),
            _ => None,
        }
    }

    pub fn anillo_de_mut(&mut self, corriente: u16) -> Option<&mut Anillo> {
        match (&mut self.corrientes, corriente) {
            (None, 0) => Some(&mut self.anillo),
            (Some(c), n) if n > 0 => c.anillos.get_mut(usize::from(n) - 1),
            _ => None,
        }
    }

    fn liberar(self, pool: &mut PoolDma) {
        for td in self.tds {
            if let Some(b) = td.datos {
                pool.liberar(b);
            }
        }
        if let Some(c) = self.corrientes {
            c.liberar(pool);
        }
        self.anillo.liberar(pool);
    }
}

/// Un aparato en su ranura.
pub struct AparatoXhci {
    pub velocidad: Velocidad,
    /// Como la dice el puerto (va al contexto de ranura).
    velocidad_raw: u8,
    ruta: u32,
    pub puerto_raiz: u8,
    tt: Option<Tt>,
    concentrador: Option<DatosConcentrador>,
    /// Microsegundos de `Max Exit Latency`.
    latencia: u16,
    ctx_salida: Bloque,
    ctx_entrada: Bloque,
    /// Por DCI.
    pub eps: Vec<Option<Punto>>,
}

/// Lo que cambia cómo se escribe el contexto de un punto en este controlador.
struct Reglas<'a> {
    /// Bytes de un contexto.
    cs: usize,
    /// Con `LEC`, `Mult` va en cero.
    lec: bool,
    rarezas: &'a Rarezas,
}

/// Índice de contexto (DCI) de un `bEndpointAddress`.
pub fn dci_de(direccion: u8) -> u8 {
    match direccion & 0x0f {
        0 => 1,
        n => n * 2 + (direccion >> 7),
    }
}

fn paquete_inicial(v: Velocidad) -> u16 {
    match v {
        Velocidad::Baja => 8,
        Velocidad::Completa | Velocidad::Alta => 64,
        _ => 512,
    }
}

/// El identificador de velocidad de la norma, para lo que cuelga de un
/// concentrador: su puerto no da uno de xHCI.
fn identificador_de(v: &VelocidadEnlace) -> u8 {
    match v.velocidad {
        _ if v.identificador != 0 => v.identificador,
        Velocidad::Completa => 1,
        Velocidad::Baja => 2,
        Velocidad::Alta => 3,
        Velocidad::Super => 4,
        Velocidad::SuperPlus if v.carriles >= 2 && v.mbps > 10_000 => 7,
        Velocidad::SuperPlus if v.carriles >= 2 => 6,
        Velocidad::SuperPlus => 5,
    }
}

/// Intervalo del contexto (exponente de 125 µs).
fn intervalo_xhci(n: &PuntoNuevo, v: Velocidad, rarezas: &Rarezas) -> u32 {
    let b = u32::from(n.punto.intervalo).max(1);
    let exponente = match (n.punto.tipo, v >= Velocidad::Alta) {
        (TipoPunto::Bulk | TipoPunto::Control, _) => return 0,
        (_, true) => b.min(16) - 1,
        // Un exponente de tramas de 1 ms.
        (TipoPunto::Isocrono, false) => b.min(16) - 1 + 3,
        // Milisegundos, a unidades de 125 µs, y de ahí al exponente.
        (TipoPunto::Interrupcion, false) => (31 - (b * 8).leading_zeros()).clamp(3, 10),
    };
    rarezas.intervalo(exponente, v >= Velocidad::Alta)
}

fn escribir_punto(bloque: &Bloque, reglas: &Reglas<'_>, p: &Punto, n: &PuntoNuevo, v: Velocidad) {
    let q = &n.punto;
    let entrada = q.es_entrada();
    let tipo_contexto = match q.tipo {
        TipoPunto::Isocrono if entrada => tipo_ep::ISOCRONO_ENTRADA,
        TipoPunto::Isocrono => tipo_ep::ISOCRONO_SALIDA,
        TipoPunto::Bulk if entrada => tipo_ep::BULK_ENTRADA,
        TipoPunto::Bulk => tipo_ep::BULK_SALIDA,
        TipoPunto::Interrupcion if entrada => tipo_ep::INTERRUPCION_ENTRADA,
        TipoPunto::Interrupcion => tipo_ep::INTERRUPCION_SALIDA,
        TipoPunto::Control => tipo_ep::CONTROL,
    };
    let periodico = matches!(q.tipo, TipoPunto::Isocrono | TipoPunto::Interrupcion);
    let mps = u32::from(q.paquete_maximo);
    let rafaga = if v >= Velocidad::Super {
        u32::from(q.rafaga.max(1)) - 1
    } else if v == Velocidad::Alta && periodico {
        u32::from(q.por_intervalo.max(1)) - 1
    } else {
        0
    };
    let mult = if v >= Velocidad::Super && q.tipo == TipoPunto::Isocrono { u32::from(q.por_intervalo.max(1)) - 1 } else { 0 };
    let esit = if !periodico {
        0
    } else if n.bytes_por_intervalo != 0 {
        n.bytes_por_intervalo
    } else {
        mps * (rafaga + 1) * (mult + 1)
    };
    let (corrientes, deq) = match &p.corrientes {
        Some(c) => {
            c.escribir_tabla();
            // Tabla lineal (`LSA`).
            ((c.exponente() << 10) | 1 << 15, c.tabla.bus)
        }
        None => (0, p.anillo.deq_actual()),
    };
    // Un isócrono no se reintenta.
    let errores = if q.tipo == TipoPunto::Isocrono { 0 } else { 3 };
    let o = (usize::from(p.dci) + 1) * reglas.cs;
    let mult = if reglas.lec { 0 } else { mult.min(3) };
    bloque.escribir32(o, (mult << 8) | corrientes | (intervalo_xhci(n, v, reglas.rarezas) << 16) | ((esit >> 16) << 24));
    bloque.escribir32(o + 4, (errores << 1) | (tipo_contexto << 3) | (rafaga << 8) | (mps << 16));
    bloque.escribir64(o + 8, deq);
    bloque.escribir32(o + 16, (if esit != 0 { esit } else { mps }) & 0xffff | ((esit & 0xffff) << 16));
}

impl AparatoXhci {
    fn escribir_ranura(&self, bloque: &Bloque, cs: usize, entradas: u8) {
        let (hub, puertos, ttt) = match &self.concentrador {
            Some(h) => (1u32, u32::from(h.puertos), u32::from(h.pensar)),
            None => (0, 0, 0),
        };
        // También en lo que cuelga de un traductor múltiple.
        let mtt = u32::from(self.concentrador.is_some_and(|h| h.tt_multiple) || self.tt.is_some_and(|t| t.multiple));
        let (tt_ranura, tt_puerto) = self.tt.map_or((0, 0), |t| (t.concentrador, t.puerto));
        bloque.escribir32(
            cs,
            (self.ruta & 0xf_ffff) | (u32::from(self.velocidad_raw) << 20) | (mtt << 25) | (hub << 26) | (u32::from(entradas) << 27),
        );
        bloque.escribir32(cs + 4, u32::from(self.latencia) | (u32::from(self.puerto_raiz) << 16) | (puertos << 24));
        bloque.escribir32(cs + 8, u32::from(tt_ranura) | (u32::from(tt_puerto) << 8) | (ttt << 16));
    }

    /// Arma el contexto de entrada con lo que `agregar` y `quitar` piden (bits
    /// por DCI; el 0 es la ranura).
    fn preparar_entrada(&self, reglas: &Reglas<'_>, agregar: u32, quitar: u32, mps0: Option<u16>) -> R<Bloque> {
        let b = self.ctx_entrada;
        b.limpiar();
        b.escribir32(0, quitar);
        b.escribir32(4, agregar);
        let mayor = self.eps.iter().rposition(|e| e.is_some()).unwrap_or(1).max(1) as u8;
        if agregar & 1 != 0 {
            self.escribir_ranura(&b, reglas.cs, mayor);
        }
        for ep in self.eps.iter().flatten().filter(|e| agregar & (1u32 << e.dci) != 0) {
            match &ep.nuevo {
                Some(n) => escribir_punto(&b, reglas, ep, n, self.velocidad),
                None => {
                    let o = 2 * reglas.cs;
                    b.escribir32(o, 0);
                    b.escribir32(o + 4, (3 << 1) | (tipo_ep::CONTROL << 3) | (u32::from(mps0.unwrap_or(ep.mps)) << 16));
                    b.escribir64(o + 8, ep.anillo.deq_actual());
                    b.escribir32(o + 16, 8);
                }
            }
        }
        Ok(b)
    }
}

impl Xhci {
    fn reglas(&self) -> Reglas<'_> {
        Reglas { cs: if self.ctx64 { 64 } else { 32 }, lec: self.hcc2 & hcc2::LEC != 0, rarezas: &self.rarezas }
    }

    pub(super) fn en_ranura(&self, ranura: u8) -> R<&AparatoXhci> {
        self.ranuras
            .get(usize::from(ranura))
            .and_then(|d| d.as_ref())
            .ok_or_else(|| ErrorUsb::nuevo(format!("la ranura {}", ranura), Causa::Desconectado))
    }

    pub(super) fn en_ranura_mut(&mut self, ranura: u8) -> R<&mut AparatoXhci> {
        self.ranuras
            .get_mut(usize::from(ranura))
            .and_then(|d| d.as_mut())
            .ok_or_else(|| ErrorUsb::nuevo(format!("la ranura {}", ranura), Causa::Desconectado))
    }

    /// El punto abierto en esa dirección.
    pub(super) fn punto_mut(&mut self, ranura: u8, direccion: u8) -> R<&mut Punto> {
        self.en_ranura_mut(ranura)?
            .eps
            .get_mut(usize::from(dci_de(direccion)))
            .and_then(|e| e.as_mut())
            .ok_or_else(|| ErrorUsb::nuevo(format!("el endpoint {:#04x} no está configurado", direccion), Causa::NoSoportado))
    }

    /// Manda una orden con el contexto de entrada de la ranura.
    fn orden_contexto(&mut self, que: &str, orden: u32, ranura: u8, agregar: u32, quitar: u32, mps0: Option<u16>, extra: u32) -> R<()> {
        let b = self.en_ranura(ranura)?.preparar_entrada(&self.reglas(), agregar, quitar, mps0)?;
        self.comando_ok(que, orden, b.bus, 0, (u32::from(ranura) << 24) | extra)?;
        Ok(())
    }

    /// Habilita una ranura y le arma su contexto.
    pub(super) fn crear(&mut self, nuevo: &NuevoAparato) -> R<u8> {
        let tipo_ranura = self
            .puertos
            .iter()
            .find(|p| p.numero == nuevo.puerto_raiz)
            .and_then(|p| self.protocolos.get(p.protocolo))
            .map_or(0, |p| p.tipo_ranura);
        let r = self.comando_ok("Habilitar ranura", trb::HABILITAR_RANURA, 0, 0, u32::from(tipo_ranura) << 16)?;
        let ranura = r.ranura;
        if ranura == 0 || usize::from(ranura) >= self.ranuras.len() {
            return Err(ErrorUsb::descriptor(format!("el controlador dio la ranura {} (hay {})", ranura, self.max_ranuras)));
        }
        if self.ranuras[usize::from(ranura)].is_some() {
            return Err(ErrorUsb::descriptor(format!("el controlador dio la ranura {}, que ya estaba en uso", ranura)));
        }
        let reservas = (|| -> R<(Bloque, Bloque, Anillo)> {
            let salida = self.pool.reservar(PAGINA, PAGINA).map_err(|e| e.en("contexto de salida"))?;
            let entrada = match self.pool.reservar(PAGINA, PAGINA) {
                Ok(b) => b,
                Err(e) => {
                    self.pool.liberar(salida);
                    return Err(e.en("contexto de entrada"));
                }
            };
            match Anillo::nuevo(&mut self.pool, TRB_CONTROL) {
                Ok(a) => Ok((salida, entrada, a)),
                Err(e) => {
                    self.pool.liberar(salida);
                    self.pool.liberar(entrada);
                    Err(e.en("anillo del endpoint 0"))
                }
            }
        })();
        let (ctx_salida, ctx_entrada, anillo) = match reservas {
            Ok(r) => r,
            Err(e) => {
                let _ = self.comando("Deshabilitar ranura", trb::DESHABILITAR_RANURA, 0, 0, u32::from(ranura) << 24);
                return Err(e);
            }
        };
        let mut eps: Vec<Option<Punto>> = (0..32).map(|_| None).collect();
        eps[1] = Some(Punto {
            dci: 1,
            direccion: 0,
            tipo: TipoPunto::Control,
            mps: paquete_inicial(nuevo.velocidad.velocidad),
            nuevo: None,
            anillo,
            corrientes: None,
            tds: VecDeque::new(),
            detenido: false,
            parado: false,
            interruptor: 0,
            corto: None,
        });
        self.dcbaa.escribir64(usize::from(ranura) * 8, ctx_salida.bus);
        self.ranuras[usize::from(ranura)] = Some(AparatoXhci {
            velocidad: nuevo.velocidad.velocidad,
            velocidad_raw: identificador_de(&nuevo.velocidad),
            ruta: nuevo.ruta,
            puerto_raiz: nuevo.puerto_raiz,
            tt: nuevo.tt,
            concentrador: None,
            latencia: 0,
            ctx_salida,
            ctx_entrada,
            eps,
        });
        Ok(ranura)
    }

    pub(super) fn dar_direccion(&mut self, ranura: u8, solo_abrir: bool) -> R<()> {
        self.orden_contexto("Direccionar aparato", trb::DIRECCIONAR, ranura, 0b11, 0, None, if solo_abrir { trb::BSR } else { 0 })
    }

    /// La que el controlador escribió en el contexto de salida.
    pub(super) fn direccion_de(&self, ranura: u8) -> u8 {
        self.en_ranura(ranura).map_or(0, |d| d.ctx_salida.leer32(12) as u8)
    }

    pub(super) fn paquete_cero(&mut self, ranura: u8, bytes: u16) -> R<()> {
        if self.punto_mut(ranura, 0)?.mps == bytes {
            return Ok(());
        }
        self.orden_contexto("Evaluar contexto (tamaño de paquete del endpoint 0)", trb::EVALUAR, ranura, 0b10, 0, Some(bytes), 0)?;
        self.punto_mut(ranura, 0)?.mps = bytes;
        Ok(())
    }

    /// Pasa la ranura a ser la de un concentrador (puertos, tiempo de pensar,
    /// traductor múltiple).
    pub(super) fn concentrador(&mut self, ranura: u8, datos: &DatosConcentrador) -> R<()> {
        self.en_ranura_mut(ranura)?.concentrador = Some(*datos);
        self.orden_contexto("Configurar endpoint (datos del concentrador)", trb::CONFIGURAR_ENDPOINT, ranura, 1, 0, None, 0)
    }

    pub(super) fn latencia(&mut self, ranura: u8, us: u16) -> R<()> {
        let antes = core::mem::replace(&mut self.en_ranura_mut(ranura)?.latencia, us);
        let r = self.orden_contexto("Evaluar contexto (latencia de salida)", trb::EVALUAR, ranura, 1, 0, None, 0);
        if r.is_err() {
            self.en_ranura_mut(ranura)?.latencia = antes;
        }
        r
    }

    /// Abre y cierra puntos con una sola orden de configuración.
    pub(super) fn abrir_puntos(&mut self, ranura: u8, cerrar: &[u8], abrir: &[PuntoNuevo]) -> R<()> {
        let mut quitar = 0u32;
        for &d in cerrar {
            let ep = self.punto_mut(ranura, d)?;
            if ep.dci == 1 || !ep.tds.is_empty() {
                return Err(ErrorUsb::nuevo(format!("cerrar el endpoint {:#04x}, que tiene trabajo o es el 0", d), Causa::Descriptor));
            }
            quitar |= 1u32 << ep.dci;
        }
        let mut agregar = 0u32;
        for n in abrir {
            let dci = dci_de(n.punto.direccion);
            let ocupado = self.en_ranura(ranura)?.eps[usize::from(dci)].is_some() && quitar & (1u32 << dci) == 0;
            if dci < 2 || n.punto.tipo == TipoPunto::Control || ocupado || agregar & (1u32 << dci) != 0 {
                return Err(ErrorUsb::nuevo(format!("abrir el endpoint {:#04x}, que es de control o ya está abierto", n.punto.direccion), Causa::Descriptor));
            }
            agregar |= 1u32 << dci;
        }
        if agregar | quitar == 0 {
            return Ok(());
        }
        let abiertos: usize = self.ranuras.iter().flatten().map(|d| d.eps.iter().flatten().count()).sum();
        if abiertos + abrir.len() > self.rarezas.max_puntos().saturating_add(cerrar.len()) {
            return Err(ErrorUsb::nuevo(format!("el controlador no admite más de {} endpoints", self.rarezas.max_puntos()), Causa::Recursos));
        }
        let mut nuevos: Vec<Punto> = Vec::new();
        for n in abrir {
            match self.armar_punto(n) {
                Ok(p) => nuevos.push(p),
                Err(e) => {
                    for p in nuevos {
                        p.liberar(&mut self.pool);
                    }
                    return Err(e);
                }
            }
        }
        // Los de antes salen de la tabla; si la orden falla, vuelven.
        let d = self.en_ranura_mut(ranura)?;
        let mut viejos: Vec<Punto> = Vec::new();
        for dci in (2..32usize).filter(|k| quitar & (1u32 << *k) != 0) {
            viejos.extend(d.eps[dci].take());
        }
        for p in nuevos {
            let dci = usize::from(p.dci);
            d.eps[dci] = Some(p);
        }
        let r = self.orden_contexto("Configurar endpoints", trb::CONFIGURAR_ENDPOINT, ranura, agregar | 1, quitar, None, 0);
        let mut sobran = viejos;
        if r.is_err()
            && let Ok(d) = self.en_ranura_mut(ranura)
        {
            let vuelven = core::mem::take(&mut sobran);
            for dci in (2..32usize).filter(|k| agregar & (1u32 << *k) != 0) {
                sobran.extend(d.eps[dci].take());
            }
            for p in vuelven {
                let dci = usize::from(p.dci);
                d.eps[dci] = Some(p);
            }
        }
        for p in sobran {
            p.liberar(&mut self.pool);
        }
        r
    }

    fn armar_punto(&mut self, n: &PuntoNuevo) -> R<Punto> {
        let tipo = n.punto.tipo;
        let trbs = match tipo {
            TipoPunto::Interrupcion => TRB_INTERRUPCION,
            TipoPunto::Isocrono => TRB_ISOCRONO,
            _ => TRB_BULK,
        };
        let direccion = n.punto.direccion;
        let mut anillo = Anillo::nuevo(&mut self.pool, trbs).map_err(|e| e.en(&format!("anillo del endpoint {:#04x}", direccion)))?;
        let mut interruptor = 0;
        if tipo == TipoPunto::Isocrono {
            if self.rarezas.tiene(Rareza::EnlaceEncadenado) {
                anillo.encadenar_enlace();
            }
            interruptor = self.interruptor_isocrono();
        }
        Ok(Punto {
            dci: dci_de(direccion),
            direccion,
            tipo,
            mps: n.punto.paquete_maximo,
            nuevo: Some(*n),
            anillo,
            corrientes: None,
            tds: VecDeque::new(),
            detenido: false,
            parado: false,
            interruptor,
            corto: None,
        })
    }

    /// Vuelve a cero la secuencia de un punto detenido y sin trabajos: la orden
    /// de configuración lo quita y lo agrega otra vez.
    pub(super) fn secuencia_a_cero(&mut self, ranura: u8, direccion: u8) -> R<()> {
        let ep = self.punto_mut(ranura, direccion)?;
        let bit = 1u32 << ep.dci;
        if bit == 2 {
            return Ok(());
        }
        if !ep.tds.is_empty() {
            return Err(ErrorUsb::nuevo(format!("el endpoint {:#04x} tiene trabajo encolado", direccion), Causa::Descriptor));
        }
        self.orden_contexto("Configurar endpoint (secuencia a cero)", trb::CONFIGURAR_ENDPOINT, ranura, 1 | bit, bit, None, 0)
    }

    /// Las que admite un punto de este controlador.
    pub(super) fn corrientes_posibles(&self) -> u16 {
        let exponente = (self.hcc1 >> hcc1::CORRIENTES_DESPLAZAMIENTO) & 0xf;
        if exponente == 0 || self.rarezas.tiene(Rareza::SinCorrientes) {
            return 0;
        }
        ((1u32 << (exponente + 1)) - 1).min(u32::from(MAX_CORRIENTES)) as u16
    }

    pub(super) fn poner_corrientes(&mut self, ranura: u8, puntos: &[u8], cuantas: u16) -> R<u16> {
        let mut dadas = cuantas.min(self.corrientes_posibles());
        if cuantas > 0 && dadas == 0 {
            return Err(ErrorUsb::nuevo("corrientes de bulk", Causa::NoSoportado));
        }
        let mut bits = 0u32;
        for &d in puntos {
            let ep = self.punto_mut(ranura, d)?;
            let admite = ep.nuevo.map_or(0, |n| n.punto.corrientes);
            if bits & (1u32 << ep.dci) != 0 || ep.tipo != TipoPunto::Bulk || !ep.tds.is_empty() || (cuantas > 0 && admite == 0) {
                return Err(ErrorUsb::nuevo(format!("corrientes en el endpoint {:#04x}", d), Causa::NoSoportado));
            }
            dadas = dadas.min(u16::try_from(admite).unwrap_or(u16::MAX));
            bits |= 1u32 << ep.dci;
        }
        if bits == 0 {
            return Ok(0);
        }
        let mut nuevas: Vec<Option<Corrientes>> = Vec::new();
        for _ in puntos {
            if cuantas == 0 {
                nuevas.push(None);
                continue;
            }
            match Corrientes::nuevas(&mut self.pool, dadas) {
                Ok(c) => nuevas.push(Some(c)),
                Err(e) => {
                    for c in nuevas.into_iter().flatten() {
                        c.liberar(&mut self.pool);
                    }
                    return Err(e.en("anillos de las corrientes"));
                }
            }
        }
        // Se cambian; si la orden falla, se vuelven a cambiar.
        self.cambiar_corrientes(ranura, puntos, &mut nuevas)?;
        let r = self.orden_contexto("Configurar endpoints (corrientes)", trb::CONFIGURAR_ENDPOINT, ranura, 1 | bits, bits, None, 0);
        if r.is_err() {
            self.cambiar_corrientes(ranura, puntos, &mut nuevas)?;
        }
        for c in nuevas.into_iter().flatten() {
            c.liberar(&mut self.pool);
        }
        r.map(|()| if cuantas == 0 { 0 } else { dadas })
    }

    fn cambiar_corrientes(&mut self, ranura: u8, puntos: &[u8], otras: &mut [Option<Corrientes>]) -> R<()> {
        for (&d, c) in puntos.iter().zip(otras) {
            core::mem::swap(&mut self.punto_mut(ranura, d)?.corrientes, c);
        }
        Ok(())
    }

    /// El puerto del aparato se reinició: solo queda el punto 0.
    pub(super) fn tras_reinicio(&mut self, ranura: u8) -> R<()> {
        if self.rarezas.tiene(Rareza::SinReiniciarAparato) {
            return Err(ErrorUsb::nuevo("Reset Device en este controlador", Causa::NoSoportado));
        }
        if !self.punto_mut(ranura, 0)?.tds.is_empty() || self.punto_mut(ranura, 0)?.detenido {
            self.vaciar(ranura, 0)?;
        }
        let r = self.comando("Reiniciar aparato", trb::REINICIAR_APARATO, 0, 0, u32::from(ranura) << 24)?;
        // Sin dirección todavía no hay nada que reiniciar.
        if r.codigo != codigo::EXITO && r.codigo != codigo::ERROR_ESTADO_CONTEXTO {
            return Err(ErrorUsb::codigo("Reiniciar aparato", r.codigo));
        }
        let d = self.en_ranura_mut(ranura)?;
        d.concentrador = None;
        d.latencia = 0;
        let cerrados: Vec<Punto> = d.eps.iter_mut().skip(2).filter_map(|e| e.take()).collect();
        for p in cerrados {
            p.liberar(&mut self.pool);
        }
        Ok(())
    }

    /// Deshabilita la ranura y suelta su memoria.
    pub(super) fn soltar_ranura(&mut self, ranura: u8) {
        if self.en_ranura(ranura).is_err() {
            return;
        }
        if !self.muerto
            && let Err(e) = self.comando("Deshabilitar ranura", trb::DESHABILITAR_RANURA, 0, 0, u32::from(ranura) << 24)
        {
            crate::nota!("{}: no se pudo deshabilitar la ranura {}: {}", self.nombre, ranura, e);
        }
        self.dcbaa.escribir64(usize::from(ranura) * 8, 0);
        self.liberar_ranura(ranura);
    }

    /// Suelta la memoria de una ranura que el controlador ya no usa.
    pub(super) fn liberar_ranura(&mut self, ranura: u8) {
        let Some(d) = self.ranuras.get_mut(usize::from(ranura)).and_then(|d| d.take()) else { return };
        for ep in d.eps.into_iter().flatten() {
            ep.liberar(&mut self.pool);
        }
        self.pool.liberar(d.ctx_salida);
        self.pool.liberar(d.ctx_entrada);
    }
}
