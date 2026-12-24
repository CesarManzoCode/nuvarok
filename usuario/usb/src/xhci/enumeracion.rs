//! Enumeración de aparatos: ranura, direccionamiento, descriptores,
//! contextos, configuración de endpoints y entrega a las clases; y la
//! retirada de un aparato (con todo lo que cuelga de él).

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use usb::velocidad;

use super::anillo::Anillo;
use super::regs::{tipo_ep, trb};
use super::{Controlador, Dispositivo, Endpoint, ManejadorActivo, pausa_ms};
use crate::clases::{InfoDispositivo, Reclamo};
use crate::descriptores::{
    self as desc, ConfiguracionUsb, DescAparato, EndpointUsb, SolicitudControl, TipoTransferencia, solicitud, tipo,
    tipo_solicitud,
};
use crate::dma::{Bloque, PAGINA};
use crate::error::{Causa, ErrorUsb, R};

/// De dónde sale un aparato nuevo.
#[derive(Clone, Debug)]
pub struct Origen {
    pub puerto_raiz: u8,
    pub ruta: u32,
    /// Identificador de velocidad como lo dice el puerto (va al contexto de ranura).
    pub velocidad_raw: u8,
    /// `usb::velocidad::*`.
    pub velocidad: u8,
    pub padre: Option<u8>,
    pub puerto_padre: u8,
    pub tt: Option<(u8, u8)>,
    pub nivel: u8,
    pub tipo_ranura: u8,
}

/// Tamaño del paquete del endpoint 0 con el que se empieza.
fn mps_inicial(v: u8) -> u16 {
    match v {
        velocidad::BAJA => 8,
        velocidad::PLENA | velocidad::ALTA => 64,
        _ => 512,
    }
}

/// Intervalo del contexto de endpoint (exponente de 125 µs).
fn intervalo_xhci(ep: &EndpointUsb, v: u8) -> u32 {
    if ep.tipo() != TipoTransferencia::Interrupcion {
        return 0;
    }
    let b = u32::from(ep.intervalo).max(1);
    if v >= velocidad::ALTA {
        b.min(16) - 1
    } else {
        // Milisegundos de baja y plena velocidad, a unidades de 125 µs, y de ahí al exponente.
        let unidades = b * 8;
        (31 - unidades.leading_zeros()).clamp(3, 10)
    }
}

fn escribir_ranura(bloque: &Bloque, cs: usize, d: &Dispositivo, entradas: u8) {
    let (hub, mtt, puertos, ttt) = match &d.hub {
        Some(h) => (1u32, u32::from(h.mtt), u32::from(h.n_puertos), u32::from(h.ttt)),
        None => (0, 0, 0, 0),
    };
    let (tt_ranura, tt_puerto) = d.tt.unwrap_or((0, 0));
    bloque.escribir32(cs, (d.ruta & 0xf_ffff) | (u32::from(d.velocidad_raw) << 20) | (mtt << 25) | (hub << 26) | (u32::from(entradas) << 27));
    bloque.escribir32(cs + 4, (u32::from(d.puerto_raiz) << 16) | (puertos << 24));
    bloque.escribir32(cs + 8, u32::from(tt_ranura) | (u32::from(tt_puerto) << 8) | (ttt << 16));
}

fn escribir_ep0(bloque: &Bloque, cs: usize, mps: u16, deq: u64) {
    let o = 2 * cs;
    bloque.escribir32(o, 0);
    bloque.escribir32(o + 4, (3 << 1) | (tipo_ep::CONTROL << 3) | (u32::from(mps) << 16));
    bloque.escribir64(o + 8, deq);
    bloque.escribir32(o + 16, 8);
}

fn escribir_endpoint(bloque: &Bloque, cs: usize, ep: &EndpointUsb, v: u8, deq: u64) -> R<()> {
    let tipo_contexto = match (ep.tipo(), ep.es_entrada()) {
        (TipoTransferencia::Bulk, false) => tipo_ep::BULK_SALIDA,
        (TipoTransferencia::Bulk, true) => tipo_ep::BULK_ENTRADA,
        (TipoTransferencia::Interrupcion, false) => tipo_ep::INTERRUPCION_SALIDA,
        (TipoTransferencia::Interrupcion, true) => tipo_ep::INTERRUPCION_ENTRADA,
        _ => {
            return Err(ErrorUsb::nuevo(
                format!("endpoint {:#04x} de tipo {:?}", ep.direccion, ep.tipo()),
                Causa::NoSoportado,
            ));
        }
    };
    let mps = u32::from(ep.tamano_paquete());
    let rafaga = if v >= velocidad::SUPER {
        u32::from(ep.companero.map_or(0, |c| c.rafaga))
    } else if v == velocidad::ALTA && ep.tipo() == TipoTransferencia::Interrupcion {
        u32::from(ep.rafagas_extra())
    } else {
        0
    };
    let esit = if ep.tipo() == TipoTransferencia::Interrupcion {
        match ep.companero {
            Some(c) if c.bytes_por_intervalo != 0 => u32::from(c.bytes_por_intervalo),
            _ => mps * (rafaga + 1),
        }
    } else {
        0
    };
    let o = (usize::from(ep.dci()) + 1) * cs;
    bloque.escribir32(o, (intervalo_xhci(ep, v) << 16) | ((esit >> 16) << 24));
    bloque.escribir32(o + 4, (3 << 1) | (tipo_contexto << 3) | (rafaga << 8) | (mps << 16));
    bloque.escribir64(o + 8, deq);
    bloque.escribir32(o + 16, (if esit != 0 { esit } else { mps }) & 0xffff | ((esit & 0xffff) << 16));
    Ok(())
}

impl Controlador {
    fn tam_contexto(&self) -> usize {
        if self.ctx64 { 64 } else { 32 }
    }

    fn dispositivo(&self, ranura: u8) -> R<&Dispositivo> {
        self.exigir_ranura(ranura)
    }

    fn dispositivo_mut(&mut self, ranura: u8) -> R<&mut Dispositivo> {
        self.ranuras
            .get_mut(usize::from(ranura))
            .and_then(|d| d.as_mut())
            .ok_or_else(|| ErrorUsb::nuevo(format!("la ranura {}", ranura), Causa::Desconectado))
    }

    /// Arma el contexto de entrada de la ranura con lo que `agregar` pide y
    /// devuelve su bloque.
    fn preparar_entrada(&mut self, ranura: u8, agregar: u32, mps0: Option<u16>, nuevos: &[EndpointUsb]) -> R<Bloque> {
        let cs = self.tam_contexto();
        let dev = self.dispositivo(ranura)?;
        let b = dev.ctx_entrada;
        b.limpiar();
        b.escribir32(4, agregar);
        let mayor = dev.eps.iter().rposition(|e| e.is_some()).unwrap_or(1).max(1) as u8;
        if agregar & 1 != 0 {
            escribir_ranura(&b, cs, dev, mayor);
        }
        if agregar & 2 != 0 {
            let ep0 = dev.eps.get(1).and_then(|e| e.as_ref()).ok_or_else(|| ErrorUsb::descriptor("sin endpoint 0"))?;
            escribir_ep0(&b, cs, mps0.unwrap_or(ep0.mps), ep0.anillo.deq_actual());
        }
        for ep in nuevos {
            let e = dev
                .eps
                .get(usize::from(ep.dci()))
                .and_then(|e| e.as_ref())
                .ok_or_else(|| ErrorUsb::descriptor(format!("endpoint {:#04x} sin anillo", ep.direccion)))?;
            escribir_endpoint(&b, cs, ep, dev.info.velocidad, e.anillo.deq_actual())?;
        }
        Ok(b)
    }

    /// Habilita una ranura, le arma su contexto y la direcciona.
    fn crear_dispositivo(&mut self, o: &Origen) -> R<u8> {
        let r = self.comando_ok("Habilitar ranura", trb::HABILITAR_RANURA, 0, 0, u32::from(o.tipo_ranura) << 16)?;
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
            match Anillo::nuevo(&mut self.pool, 64) {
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
        let mps = mps_inicial(o.velocidad);
        let mut eps: Vec<Option<Endpoint>> = (0..32).map(|_| None).collect();
        eps[1] = Some(Endpoint {
            dci: 1,
            direccion: 0,
            tipo: TipoTransferencia::Control,
            entrada: false,
            mps,
            descriptor: None,
            anillo,
            tds: VecDeque::new(),
            periodica: None,
            errores: 0,
            detenido: false,
        });
        let info = InfoDispositivo {
            id: self.id_de(ranura),
            controlador: self.indice as u8,
            ranura,
            velocidad: o.velocidad,
            ..InfoDispositivo::default()
        };
        self.dcbaa.escribir64(usize::from(ranura) * 8, ctx_salida.bus);
        self.ranuras[usize::from(ranura)] = Some(Dispositivo {
            ranura,
            info,
            desc: DescAparato::default(),
            velocidad_raw: o.velocidad_raw,
            ruta: o.ruta,
            puerto_raiz: o.puerto_raiz,
            nivel: o.nivel,
            padre: o.padre,
            puerto_padre: o.puerto_padre,
            tt: o.tt,
            ctx_salida,
            ctx_entrada,
            eps,
            config: None,
            direccionado: false,
            configurado: false,
            manejadores: Vec::new(),
            hub: None,
        });
        let direccionar = (|| -> R<()> {
            let b = self.preparar_entrada(ranura, 0b11, None, &[])?;
            self.comando_ok("Direccionar aparato", trb::DIRECCIONAR, b.bus, 0, u32::from(ranura) << 24)?;
            self.dispositivo_mut(ranura)?.direccionado = true;
            Ok(())
        })();
        if let Err(e) = direccionar {
            self.quitar_dispositivo(ranura, false);
            return Err(e);
        }
        Ok(ranura)
    }

    fn pedir_descriptor(&mut self, ranura: u8, tipo_d: u8, indice: u8, idioma: u16, largo: usize) -> R<Vec<u8>> {
        self.control(ranura, SolicitudControl::descriptor(tipo_d, indice, idioma), &[], largo)
    }

    /// Enumera un aparato nuevo hasta dejarlo entregado a sus clases. Si algo
    /// falla, la ranura se libera.
    pub fn enumerar(&mut self, o: Origen) -> R<u8> {
        let ranura = self.crear_dispositivo(&o).map_err(|e| e.en("crear el aparato"))?;
        match self.preparar_dispositivo(ranura, &o) {
            Ok(()) => Ok(ranura),
            Err(e) => {
                self.quitar_dispositivo(ranura, false);
                Err(e)
            }
        }
    }

    fn preparar_dispositivo(&mut self, ranura: u8, o: &Origen) -> R<()> {
        pausa_ms(10);
        // Los primeros 8 bytes dan el tamaño de paquete del endpoint 0.
        let mut ultimo = None;
        let mut primeros = Vec::new();
        for intento in 0..3 {
            match self.pedir_descriptor(ranura, tipo::DISPOSITIVO, 0, 0, 8) {
                Ok(b) if b.len() >= 8 && b[1] == tipo::DISPOSITIVO => {
                    primeros = b;
                    ultimo = None;
                    break;
                }
                Ok(b) => ultimo = Some(ErrorUsb::descriptor(format!("descriptor de aparato de {} bytes: {:02x?}", b.len(), b))),
                Err(e) => {
                    if e.es_plazo() || e.es_desconexion() || e.es_muerte() {
                        return Err(e.en("descriptor de aparato (8 bytes)"));
                    }
                    ultimo = Some(e);
                }
            }
            if intento < 2 {
                pausa_ms(30);
            }
        }
        if let Some(e) = ultimo {
            return Err(e.en("descriptor de aparato (8 bytes)"));
        }
        let mps_real = if o.velocidad >= velocidad::SUPER {
            if primeros[7] > 15 || primeros[7] < 9 {
                return Err(ErrorUsb::descriptor(format!("bMaxPacketSize0 = {} en un aparato SuperSpeed", primeros[7])));
            }
            1u16 << primeros[7]
        } else {
            u16::from(primeros[7])
        };
        if mps_real == 0 || mps_real > 512 {
            return Err(ErrorUsb::descriptor(format!("tamaño de paquete del endpoint 0 inválido: {}", mps_real)));
        }
        let actual = self.dispositivo(ranura)?.eps[1].as_ref().map_or(0, |e| e.mps);
        if mps_real != actual {
            let b = self.preparar_entrada(ranura, 0b10, Some(mps_real), &[])?;
            self.comando_ok("Evaluar contexto (tamaño de paquete del endpoint 0)", trb::EVALUAR, b.bus, 0, u32::from(ranura) << 24)?;
            if let Some(Some(ep)) = self.dispositivo_mut(ranura)?.eps.get_mut(1) {
                ep.mps = mps_real;
            }
        }
        let completo = self.pedir_descriptor(ranura, tipo::DISPOSITIVO, 0, 0, 18).map_err(|e| e.en("descriptor de aparato"))?;
        let d = DescAparato::leer(&completo)
            .ok_or_else(|| ErrorUsb::descriptor(format!("descriptor de aparato ilegible: {:02x?}", completo)))?;
        {
            let dev = self.dispositivo_mut(ranura)?;
            dev.desc = d;
            dev.info.fabricante = d.fabricante;
            dev.info.producto = d.producto;
            dev.info.bcd_usb = d.bcd_usb;
            dev.info.bcd_dispositivo = d.bcd_dispositivo;
            dev.info.clase = d.clase;
            dev.info.subclase = d.subclase;
            dev.info.protocolo = d.protocolo;
        }
        // Configuraciones.
        let mut configuraciones: Vec<ConfiguracionUsb> = Vec::new();
        for i in 0..d.configuraciones.min(4) {
            let cabecera = match self.pedir_descriptor(ranura, tipo::CONFIGURACION, i, 0, 9) {
                Ok(b) if b.len() >= 9 => b,
                Ok(b) => {
                    crate::nota!("{} ranura {}: configuración {}: {} bytes en vez de 9", self.nombre, ranura, i, b.len());
                    continue;
                }
                Err(e) => {
                    if e.es_plazo() || e.es_desconexion() || e.es_muerte() {
                        return Err(e.en("descriptor de configuración"));
                    }
                    crate::nota!("{} ranura {}: configuración {}: {}", self.nombre, ranura, i, e);
                    continue;
                }
            };
            let total = usize::from(u16::from_le_bytes([cabecera[2], cabecera[3]])).clamp(9, 4096);
            let todo = self.pedir_descriptor(ranura, tipo::CONFIGURACION, i, 0, total).map_err(|e| e.en(&format!("configuración {} completa", i)))?;
            match ConfiguracionUsb::leer(&todo) {
                Some(c) => configuraciones.push(c),
                None => crate::nota!("{} ranura {}: configuración {} ilegible: {:02x?}", self.nombre, ranura, i, todo),
            }
        }
        self.leer_cadenas(ranura, &d);
        let info = self.dispositivo(ranura)?.info.clone();
        crate::nota!(
            "{} ranura {}: {:04x}:{:04x} clase {:02x}/{:02x}/{:02x} USB {:x}.{:02x} {} en el puerto raíz {} (ruta {:#x}, nivel {}){}{}",
            self.nombre,
            ranura,
            d.fabricante,
            d.producto,
            d.clase,
            d.subclase,
            d.protocolo,
            d.bcd_usb >> 8,
            d.bcd_usb & 0xff,
            usb::nombre_velocidad(o.velocidad),
            o.puerto_raiz,
            o.ruta,
            o.nivel,
            if info.cadena_producto.is_empty() { String::new() } else { format!(" «{}»", info.cadena_producto) },
            if info.cadena_fabricante.is_empty() { String::new() } else { format!(" de «{}»", info.cadena_fabricante) },
        );
        for c in &configuraciones {
            for i in &c.interfaces {
                crate::nota!(
                    "{} ranura {}: configuración {} interfaz {}.{} clase {:02x}/{:02x}/{:02x} ({}), {} endpoints",
                    self.nombre,
                    ranura,
                    c.valor,
                    i.numero,
                    i.alterna,
                    i.clase,
                    i.subclase,
                    i.protocolo,
                    usb::nombre_clase(i.clase),
                    i.endpoints.len()
                );
            }
        }
        if d.clase == 9 {
            let Some(c) = configuraciones.first() else {
                return Err(ErrorUsb::descriptor("concentrador sin configuración"));
            };
            self.configurar_hub(ranura, c).map_err(|e| e.en("concentrador"))?;
        } else {
            self.asignar_clases(ranura, &configuraciones)?;
        }
        self.generacion += 1;
        let ev = self.evento_conexion(self.dispositivo(ranura)?, true);
        self.salida.push(ev);
        if d.clase == 9 {
            self.escanear_hub(ranura);
        }
        Ok(())
    }

    /// Lee las cadenas de producto y fabricante, si las tiene. Un fallo se
    /// anota y se sigue.
    fn leer_cadenas(&mut self, ranura: u8, d: &DescAparato) {
        if d.i_producto == 0 && d.i_fabricante == 0 {
            return;
        }
        let idioma = self
            .pedir_descriptor(ranura, tipo::CADENA, 0, 0, 4)
            .ok()
            .filter(|b| b.len() >= 4)
            .map_or(0x0409, |b| u16::from_le_bytes([b[2], b[3]]));
        for (indice, es_producto) in [(d.i_producto, true), (d.i_fabricante, false)] {
            if indice == 0 {
                continue;
            }
            match self.pedir_descriptor(ranura, tipo::CADENA, indice, idioma, 128) {
                Ok(b) => {
                    let texto = desc::cadena(&b);
                    if let Ok(dev) = self.dispositivo_mut(ranura) {
                        if es_producto {
                            dev.info.cadena_producto = texto;
                        } else {
                            dev.info.cadena_fabricante = texto;
                        }
                    }
                }
                Err(e) => {
                    crate::nota!("{} ranura {}: cadena {}: {}", self.nombre, ranura, indice, e);
                    if e.es_plazo() || e.es_desconexion() {
                        return;
                    }
                }
            }
        }
    }

    /// Agrega los endpoints al contexto de la ranura con una orden de
    /// configuración.
    pub fn configurar_endpoints(&mut self, ranura: u8, eps: &[EndpointUsb]) -> R<()> {
        let mut nuevos: Vec<EndpointUsb> = Vec::new();
        for ep in eps {
            let dci = usize::from(ep.dci());
            if dci < 2 || dci > 31 {
                return Err(ErrorUsb::descriptor(format!("endpoint {:#04x} con DCI {}", ep.direccion, dci)));
            }
            if self.dispositivo(ranura)?.eps[dci].is_some() || nuevos.iter().any(|n| n.dci() == ep.dci()) {
                continue;
            }
            let n = if ep.tipo() == TipoTransferencia::Interrupcion { 16 } else { 64 };
            let anillo = Anillo::nuevo(&mut self.pool, n).map_err(|e| e.en(&format!("anillo del endpoint {:#04x}", ep.direccion)))?;
            self.dispositivo_mut(ranura)?.eps[dci] = Some(Endpoint {
                dci: dci as u8,
                direccion: ep.direccion,
                tipo: ep.tipo(),
                entrada: ep.es_entrada(),
                mps: ep.tamano_paquete(),
                descriptor: Some(*ep),
                anillo,
                tds: VecDeque::new(),
                periodica: None,
                errores: 0,
                detenido: false,
            });
            nuevos.push(*ep);
        }
        if nuevos.is_empty() {
            return Ok(());
        }
        let mut agregar = 1u32;
        for ep in &nuevos {
            agregar |= 1 << ep.dci();
        }
        let resultado = self
            .preparar_entrada(ranura, agregar, None, &nuevos)
            .and_then(|b| self.comando_ok("Configurar endpoints", trb::CONFIGURAR_ENDPOINT, b.bus, 0, u32::from(ranura) << 24));
        if let Err(e) = resultado {
            for ep in &nuevos {
                self.quitar_endpoint(ranura, ep.dci());
            }
            return Err(e);
        }
        Ok(())
    }

    /// Vuelve a cero la secuencia de paquetes de un endpoint detenido y sin
    /// trabajos: la orden de configuración lo quita y lo agrega otra vez.
    pub fn reiniciar_secuencia(&mut self, ranura: u8, direccion: u8) -> R<()> {
        let dci = self.dci_de(ranura, direccion)?;
        let ep = self
            .dispositivo(ranura)?
            .eps
            .get(usize::from(dci))
            .and_then(|e| e.as_ref())
            .and_then(|e| e.descriptor)
            .ok_or_else(|| ErrorUsb::descriptor(format!("endpoint {:#04x} sin descriptor", direccion)))?;
        let b = self.preparar_entrada(ranura, 1 | 1 << dci, None, &[ep])?;
        b.escribir32(0, 1 << dci);
        self.comando_ok("Configurar endpoint (secuencia a cero)", trb::CONFIGURAR_ENDPOINT, b.bus, 0, u32::from(ranura) << 24)?;
        Ok(())
    }

    /// Libera el anillo y lo que tenga un endpoint (sin hablar con el controlador).
    fn quitar_endpoint(&mut self, ranura: u8, dci: u8) {
        let ep = self
            .ranuras
            .get_mut(usize::from(ranura))
            .and_then(|d| d.as_mut())
            .and_then(|d| d.eps.get_mut(usize::from(dci)))
            .and_then(|e| e.take());
        if let Some(mut ep) = ep {
            for td in ep.tds.drain(..) {
                if let (Some(b), false) = (td.datos, td.periodica) {
                    self.pool.liberar(b);
                }
            }
            for b in ep.periodica.take().into_iter().flat_map(|p| p.buferes) {
                self.pool.liberar(b);
            }
            ep.anillo.liberar(&mut self.pool);
        }
    }

    /// Ofrece el aparato a las clases, y a las que reclaman algo les arma sus
    /// endpoints y los pone a andar.
    fn asignar_clases(&mut self, ranura: u8, configuraciones: &[ConfiguracionUsb]) -> R<()> {
        let info = self.dispositivo(ranura)?.info.clone();
        let mut elegido: Option<(usize, Vec<(usize, Reclamo)>)> = None;
        for (ci, cfg) in configuraciones.iter().enumerate() {
            let mut reclamos: Vec<(usize, Reclamo)> = Vec::new();
            let mut usadas: Vec<u8> = Vec::new();
            for (k, clase) in self.clases.iter().enumerate() {
                for r in clase.reconocer(&info, cfg) {
                    if r.interfaces.iter().any(|(n, _)| usadas.contains(n)) {
                        continue;
                    }
                    usadas.extend(r.interfaces.iter().map(|(n, _)| *n));
                    reclamos.push((k, r));
                }
            }
            if !reclamos.is_empty() {
                elegido = Some((ci, reclamos));
                break;
            }
        }
        let Some((ci, reclamos)) = elegido else {
            crate::nota!("{} ranura {}: ninguna clase reclama sus interfaces; queda direccionado y sin configurar", self.nombre, ranura);
            return Ok(());
        };
        let cfg = &configuraciones[ci];
        let mut manejadores = Vec::new();
        for (k, r) in &reclamos {
            match self.clases[*k].crear(&info, cfg, r) {
                Ok(m) => manejadores.push((m, r.clone())),
                Err(e) => crate::error!("{} ranura {}: la clase {} no pudo atender {:?}: {}", self.nombre, ranura, self.clases[*k].nombre(), r.interfaces, e),
            }
        }
        if manejadores.is_empty() {
            return Ok(());
        }
        let mut eps: Vec<EndpointUsb> = Vec::new();
        for (_, r) in &manejadores {
            for &(n, alt) in &r.interfaces {
                if let Some(i) = cfg.interfaz(n, alt) {
                    eps.extend(i.endpoints.iter().filter(|e| e.tipo() != TipoTransferencia::Control).copied());
                }
            }
        }
        self.configurar_endpoints(ranura, &eps)?;
        let fijar = SolicitudControl::nueva(
            tipo_solicitud::SALIDA | tipo_solicitud::ESTANDAR | tipo_solicitud::DISPOSITIVO,
            solicitud::FIJAR_CONFIGURACION,
            u16::from(cfg.valor),
            0,
        );
        self.control(ranura, fijar, &[], 0).map_err(|e| e.en(&format!("SET_CONFIGURATION({})", cfg.valor)))?;
        for (_, r) in &manejadores {
            for &(n, alt) in &r.interfaces {
                if alt != 0 {
                    let s = SolicitudControl::nueva(
                        tipo_solicitud::SALIDA | tipo_solicitud::ESTANDAR | tipo_solicitud::INTERFAZ,
                        solicitud::FIJAR_INTERFAZ,
                        u16::from(alt),
                        u16::from(n),
                    );
                    self.control(ranura, s, &[], 0).map_err(|e| e.en(&format!("SET_INTERFACE({}, {})", n, alt)))?;
                }
            }
        }
        {
            let dev = self.dispositivo_mut(ranura)?;
            dev.configurado = true;
            dev.config = Some(cfg.clone());
            for (m, r) in manejadores {
                let mut endpoints = Vec::new();
                let mut interfaces = Vec::new();
                for &(n, alt) in &r.interfaces {
                    interfaces.push(n);
                    if let Some(i) = cfg.interfaz(n, alt) {
                        endpoints.extend(i.endpoints.iter().filter(|e| e.tipo() != TipoTransferencia::Control).map(|e| e.dci()));
                    }
                }
                dev.manejadores.push(ManejadorActivo { nombre: m.nombre(), objeto: Some(m), endpoints, interfaces });
            }
        }
        let cuantos = self.dispositivo(ranura)?.manejadores.len();
        let mut fallidos: Vec<usize> = Vec::new();
        for idx in 0..cuantos {
            let mut resultado: Option<R<()>> = None;
            let mut nombre = String::new();
            self.llamar_manejador(ranura, idx, |obj, ctx| {
                resultado = Some(obj.iniciar(ctx));
                nombre = obj.nombre();
            });
            match resultado {
                Some(Ok(())) => {
                    crate::nota!("{} ranura {}: atendido por {}", self.nombre, ranura, nombre);
                    if let Some(m) = self.dispositivo_mut(ranura)?.manejadores.get_mut(idx) {
                        m.nombre = nombre;
                    }
                }
                Some(Err(e)) => {
                    crate::error!("{} ranura {}: {} no pudo arrancar: {}", self.nombre, ranura, nombre, e);
                    fallidos.push(idx);
                }
                None => fallidos.push(idx),
            }
        }
        for idx in fallidos.into_iter().rev() {
            self.dispositivo_mut(ranura)?.manejadores.remove(idx);
        }
        Ok(())
    }

    /// Quita un aparato y todo lo que cuelga de él: avisa a sus manejadores,
    /// deshabilita la ranura y libera su memoria.
    pub fn quitar_dispositivo(&mut self, ranura: u8, publicar: bool) {
        let hijos: Vec<u8> = match self.ranuras.get(usize::from(ranura)) {
            Some(Some(d)) => d.hub.as_ref().map(|h| h.hijos.iter().flatten().copied().collect()).unwrap_or_default(),
            _ => return,
        };
        for h in hijos {
            self.quitar_dispositivo(h, publicar);
        }
        let n = self.ranuras[usize::from(ranura)].as_ref().map_or(0, |d| d.manejadores.len());
        for i in 0..n {
            self.llamar_manejador(ranura, i, |obj, ctx| obj.desconectado(ctx));
        }
        if publicar {
            if let Some(Some(d)) = self.ranuras.get(usize::from(ranura)) {
                let ev = self.evento_conexion(d, false);
                self.salida.push(ev);
            }
        }
        if !self.muerto {
            if let Err(e) = self.comando("Deshabilitar ranura", trb::DESHABILITAR_RANURA, 0, 0, u32::from(ranura) << 24) {
                crate::nota!("{}: no se pudo deshabilitar la ranura {}: {}", self.nombre, ranura, e);
            }
        }
        self.dcbaa.escribir64(usize::from(ranura) * 8, 0);
        let Some(mut dev) = self.ranuras[usize::from(ranura)].take() else { return };
        for ep in dev.eps.iter_mut() {
            if let Some(mut e) = ep.take() {
                for td in e.tds.drain(..) {
                    if let (Some(b), false) = (td.datos, td.periodica) {
                        self.pool.liberar(b);
                    }
                }
                for b in e.periodica.take().into_iter().flat_map(|p| p.buferes) {
                    self.pool.liberar(b);
                }
                e.anillo.liberar(&mut self.pool);
            }
        }
        self.pool.liberar(dev.ctx_salida);
        self.pool.liberar(dev.ctx_entrada);
        match dev.padre {
            Some(p) => {
                if let Some(Some(h)) = self.ranuras.get_mut(usize::from(p)).map(|d| d.as_mut().and_then(|d| d.hub.as_mut())) {
                    for hijo in h.hijos.iter_mut() {
                        if *hijo == Some(ranura) {
                            *hijo = None;
                        }
                    }
                }
            }
            None => {
                for p in self.puertos.iter_mut() {
                    if p.dispositivo == Some(ranura) {
                        p.dispositivo = None;
                    }
                }
            }
        }
        self.completadas.retain(|c| c.ranura != ranura);
        self.recuperar.retain(|&(r, _)| r != ranura);
        self.generacion += 1;
        crate::nota!("{}: ranura {} liberada ({:04x}:{:04x})", self.nombre, ranura, dev.info.fabricante, dev.info.producto);
    }

    /// Ayuda para los concentradores: agrega a la configuración de la ranura
    /// el estado de concentrador (puertos, tiempo de pensar, TT múltiple).
    pub fn evaluar_concentrador(&mut self, ranura: u8) -> R<()> {
        let b = self.preparar_entrada(ranura, 1, None, &[])?;
        self.comando_ok("Configurar endpoint (datos del concentrador)", trb::CONFIGURAR_ENDPOINT, b.bus, 0, u32::from(ranura) << 24)?;
        Ok(())
    }
}

#[allow(dead_code)]
fn _vec() -> Vec<u8> {
    vec![]
}
