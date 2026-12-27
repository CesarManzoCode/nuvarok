//! Transferencias: lo que se encola en los anillos de los puntos, cómo termina
//! (eventos de transferencia) y cómo se vacía un punto, detenido o no por un
//! error.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::usb::{Datos, Fin, Modo, PaqueteIsocrono, Pedido, Suceso, Terminada, TipoPunto, Velocidad};
use controlador::{Causa as CausaFallo, Fallo};

use super::Xhci;
use super::anillo::Trb;
use super::aparatos::{Punto, TIPO_CORRIENTE, dci_de};
use super::rarezas::Rareza;
use super::regs::{self, VUELTA_MFINDEX, codigo, trb};
use crate::dma::{Bloque, PAGINA};
use crate::error::{ErrorUsb, R};

/// Bytes de una transferencia como mucho.
pub const MAX_TRANSFERENCIA: usize = 256 * 1024;
/// Paquetes de una isócrona como mucho.
pub const MAX_PAQUETES: usize = 256;
/// Un TRB no puede cruzar un múltiplo de esto.
const FRONTERA: u64 = 0x1_0000;
/// Cada cuántos paquetes isócronos interrumpe uno, además del último.
const PAQUETES_POR_AVISO: usize = 8;

/// Un trabajo en el anillo de un punto.
pub struct Td {
    pub id: u64,
    primero: usize,
    cantidad: usize,
    pub datos: Option<Bloque>,
    largo: usize,
    entrada: bool,
    control: bool,
    /// Lo que faltó en la etapa de datos de una de control.
    residuo: u32,
    corriente: u16,
    /// Bytes de cada TRB; vacío si es uno solo o es de control.
    largos: Vec<u32>,
    paquetes: Vec<Paquete>,
    trama: Option<u32>,
}

/// Un paquete isócrono en vuelo.
struct Paquete {
    /// Su primer TRB, contado desde el primero del trabajo, y cuántos son.
    desde: usize,
    cantidad: usize,
    fin: PaqueteIsocrono,
    listo: bool,
}

fn alineacion_de(largo: usize) -> usize {
    largo.max(1).next_power_of_two().clamp(64, 65536)
}

fn argumento(texto: impl Into<alloc::string::String>) -> Fallo {
    Fallo::nuevo(CausaFallo::Argumento, texto)
}

/// Los trozos de `largo` bytes desde `desde` en una lista de tramos, sin cruzar
/// `FRONTERA`. Uno vacío si `largo` es 0.
fn trozos(tramos: &[(u64, usize)], mut desde: usize, mut largo: usize) -> Vec<(u64, u32)> {
    let mut lista = Vec::new();
    for &(bus, mide) in tramos {
        if desde >= mide {
            desde -= mide;
            continue;
        }
        let (mut bus, mut hay) = (bus + desde as u64, mide - desde);
        desde = 0;
        while hay > 0 && largo > 0 {
            let n = hay.min(largo).min((FRONTERA - bus % FRONTERA) as usize);
            lista.push((bus, n as u32));
            bus += n as u64;
            hay -= n;
            largo -= n;
        }
        if largo == 0 {
            break;
        }
    }
    if lista.is_empty() {
        lista.push((tramos.first().map_or(0, |t| t.0), 0));
    }
    lista
}

/// Cómo terminó, según el código de finalización.
fn fin_de(cod: u8) -> Fin {
    match cod {
        codigo::EXITO => Fin::Bien,
        codigo::PAQUETE_CORTO => Fin::Corta,
        codigo::STALL => Fin::Rechazo,
        codigo::ERROR_TRANSACCION => Fin::Transaccion,
        codigo::BABBLE | codigo::DESBORDE_ISOCRONO => Fin::Desborde,
        codigo::TRANSACCION_PARTIDA => Fin::Partida,
        codigo::ERROR_BUFER => Fin::Bufer,
        codigo::SERVICIO_PERDIDO => Fin::Perdida,
        _ => Fin::Otro,
    }
}

impl Xhci {
    /// Una transferencia terminó (o falló) según el controlador.
    pub(super) fn evento_transferencia(&mut self, t: Trb) {
        let ranura = t.ranura();
        let dci = t.endpoint();
        let cod = t.codigo();
        match cod {
            // Lo detuvo una orden: el trabajo sigue en su anillo.
            codigo::DETENIDO | codigo::DETENIDO_LARGO_INVALIDO | codigo::DETENIDO_PAQUETE_CORTO => return,
            // Un anillo isócrono se quedó sin trabajo: vuelve a andar con el siguiente timbre.
            codigo::ANILLO_VACIO | codigo::ANILLO_SIN_LUGAR => return,
            _ => {}
        }
        let exito = cod == codigo::EXITO || cod == codigo::PAQUETE_CORTO;
        let Some(Some(d)) = self.ranuras.get_mut(usize::from(ranura)) else {
            crate::nota!("{}: evento de transferencia de la ranura {} que no existe (código {})", self.nombre, ranura, cod);
            return;
        };
        let Some(Some(ep)) = d.eps.get_mut(usize::from(dci)) else {
            crate::nota!("{}: evento de transferencia del endpoint {} de la ranura {} que no existe (código {})", self.nombre, dci, ranura, cod);
            return;
        };
        let hallado = ep.tds.iter().enumerate().find_map(|(k, td)| {
            let anillo = ep.anillo_de(td.corriente)?;
            let d = anillo.distancia(td.primero, anillo.indice_de(t.parametro)?);
            (d < td.cantidad).then_some((k, d))
        });
        let Some((posicion, trb_n)) = hallado else {
            let tardio = match (ep.corto, ep.anillo.indice_de(t.parametro)) {
                (Some((primero, cantidad)), Some(i)) => ep.anillo.distancia(primero, i) < cantidad,
                _ => false,
            };
            // Un paquete isócrono perdido puede llegar sin decir cuál fue.
            if !tardio && cod != codigo::SERVICIO_PERDIDO {
                crate::nota!(
                    "{}: evento de transferencia sin trabajo pendiente (ranura {}, endpoint {}, TRB {:#x}, código {} {})",
                    self.nombre,
                    ranura,
                    dci,
                    t.parametro,
                    cod,
                    regs::nombre_codigo(cod)
                );
            }
            return;
        };
        let direccion = ep.direccion;
        // Los anteriores de su mismo anillo que no avisaron.
        let corriente = ep.tds[posicion].corriente;
        let mut saltados: Vec<Td> = Vec::new();
        let mut k = 0;
        let mut quedan = posicion;
        while k < quedan {
            if ep.tds[k].corriente == corriente
                && let Some(td) = ep.tds.remove(k)
            {
                saltados.push(td);
                quedan -= 1;
            } else {
                k += 1;
            }
        }
        for td in saltados {
            self.terminar(ranura, direccion, td, codigo::SERVICIO_PERDIDO, 0, false);
        }
        let Some(ep) = self.ranuras[usize::from(ranura)].as_mut().and_then(|d| d.eps[usize::from(dci)].as_mut()) else { return };
        let Some(td) = ep.tds.get_mut(quedan) else { return };
        let ultimo = trb_n + 1 == td.cantidad;
        let residuo = t.residuo();
        if !td.paquetes.is_empty() {
            let listo = anotar_paquete(td, trb_n, cod, residuo);
            if !listo {
                return;
            }
            let cabo = (td.primero, td.cantidad);
            ep.corto = (!ultimo).then_some(cabo);
            if let Some(td) = ep.tds.remove(quedan) {
                self.terminar(ranura, direccion, td, codigo::EXITO, 0, true);
            }
            return;
        }
        if exito && !ultimo {
            if td.control {
                if cod == codigo::PAQUETE_CORTO {
                    td.residuo = residuo;
                }
                return;
            }
            if cod == codigo::EXITO {
                return;
            }
        }
        // Bytes que pasaron: los TRB de antes, y de este lo que no faltó.
        let transferidos = if td.control {
            td.largo.saturating_sub(td.residuo as usize)
        } else {
            let antes: usize = td.largos.iter().take(trb_n).map(|&n| n as usize).sum();
            let este = td.largos.get(trb_n).map_or(td.largo, |&n| n as usize);
            antes + este.saturating_sub(residuo as usize)
        };
        ep.corto = (!ultimo).then_some((td.primero, td.cantidad));
        if !exito {
            ep.detenido = true;
        }
        if let Some(td) = ep.tds.remove(quedan) {
            self.terminar(ranura, direccion, td, cod, transferidos, true);
        }
    }

    /// Suelta lo de un trabajo que salió del anillo y avisa su fin.
    fn terminar(&mut self, ranura: u8, punto: u8, mut td: Td, cod: u8, transferidos: usize, avisado: bool) {
        let isocrona = !td.paquetes.is_empty();
        let paquetes: Vec<PaqueteIsocrono> = core::mem::take(&mut td.paquetes).into_iter().map(|p| p.fin).collect();
        let largo = if isocrona { paquetes.iter().map(|p| p.largo as usize).sum() } else { transferidos.min(td.largo) };
        let fin = match fin_de(cod) {
            Fin::Perdida if isocrona => Fin::Bien,
            // Terminó sin que el controlador lo dijera.
            Fin::Perdida if !avisado => Fin::Otro,
            f => f,
        };
        let mut datos = Vec::new();
        if let Some(b) = td.datos {
            if td.entrada && fin.bien() {
                // En una isócrona, entero: cada paquete está en su lugar.
                datos = b.a_vec(if isocrona { td.largo } else { largo });
            }
            self.pool.liberar(b);
        }
        let trama = match td.trama {
            Some(t) => t,
            None if isocrona => self.trama_de_inicio(ranura, punto, paquetes.len()),
            None => 0,
        };
        self.sucesos.push_back(Suceso::Terminada(Terminada { ranura, punto, id: td.id, fin, codigo: u32::from(cod), largo, datos, paquetes, trama }));
    }

    /// La microtrama en que empezó una isócrona que acaba de terminar.
    fn trama_de_inicio(&self, ranura: u8, punto: u8, paquetes: usize) -> u32 {
        let ahora = self.mmio.leer32(self.rt + regs::MFINDEX) % VUELTA_MFINDEX;
        let intervalo = self
            .en_ranura(ranura)
            .ok()
            .and_then(|d| Some((d.velocidad, d.eps[usize::from(dci_de(punto))].as_ref()?.nuevo?)))
            .map_or(1, |(v, n)| {
                let exponente = u32::from(n.punto.intervalo.clamp(1, 16)) - 1;
                if v >= Velocidad::Alta { 1u32 << exponente } else { 8u32 << exponente.min(10) }
            });
        let dura = intervalo.wrapping_mul(paquetes as u32) % VUELTA_MFINDEX;
        (ahora + VUELTA_MFINDEX - dura) % VUELTA_MFINDEX
    }

    /// Encola un pedido y toca el timbre.
    pub(super) fn encolar_pedido(&mut self, ranura: u8, p: &Pedido<'_>) -> Result<(), Fallo> {
        if self.muerto {
            return Err(Fallo::ausente("encolar una transferencia"));
        }
        let version = self.version;
        let velocidad = self.en_ranura(ranura)?.velocidad;
        let sin_bei = self.rarezas.tiene(Rareza::SinBei) || self.interrupcion.is_none();
        let ep = self.punto_mut(ranura, p.punto)?;
        if ep.detenido {
            return Err(Fallo::nuevo(CausaFallo::Rechazado, format!("el endpoint {:#04x} está detenido por un error", p.punto)));
        }
        let (tipo, mps, interruptor) = (ep.tipo, u32::from(ep.mps.max(1)), ep.interruptor);
        let datos_nuevos = ep.nuevo;
        let (largo, entrada) = (p.datos.largo(), p.datos.entran());
        if largo > MAX_TRANSFERENCIA {
            return Err(argumento(format!("una transferencia de {} bytes; el máximo es {}", largo, MAX_TRANSFERENCIA)));
        }
        let corriente = match p.modo {
            Modo::Normal { corriente, .. } => corriente,
            _ => 0,
        };
        let modo_bien = match p.modo {
            Modo::Control(s) => {
                tipo == TipoPunto::Control
                    && largo == usize::from(u16::from_le_bytes([s[6], s[7]]))
                    && (largo == 0 || entrada == (s[0] & 0x80 != 0))
                    && !matches!(p.datos, Datos::Fijados { .. })
            }
            Modo::Normal { .. } => matches!(tipo, TipoPunto::Bulk | TipoPunto::Interrupcion),
            Modo::Isocrona { paquetes, .. } => {
                tipo == TipoPunto::Isocrono
                    && !paquetes.is_empty()
                    && paquetes.len() <= MAX_PAQUETES
                    && paquetes.iter().fold(0usize, |n, &q| n.saturating_add(q as usize)) == largo
            }
        };
        if !modo_bien || ep.anillo_de(corriente).is_none() || (tipo != TipoPunto::Control && largo > 0 && entrada != (p.punto & 0x80 != 0)) {
            return Err(argumento(format!("la transferencia no va con el endpoint {:#04x} ({:?}, corriente {})", p.punto, tipo, corriente)));
        }

        // La memoria: propia, copiada, o la que ya fijó quien encola.
        let mut bloque = None;
        let tramos: Vec<(u64, usize)> = match p.datos {
            Datos::Nada => Vec::new(),
            Datos::Fijados { tramos, .. } => {
                let cubre = tramos.iter().fold(0usize, |n, t| n.saturating_add(t.largo));
                if cubre < largo || tramos.iter().any(|t| t.bus % PAGINA as u64 != 0) {
                    return Err(argumento("los tramos fijados no cubren la transferencia o no empiezan en una página"));
                }
                tramos.iter().map(|t| (t.bus, t.largo)).collect()
            }
            Datos::Salen(_) | Datos::Entran(_) if largo == 0 => Vec::new(),
            Datos::Salen(_) | Datos::Entran(_) => {
                let b = self.pool.reservar_sin_limpiar(largo, alineacion_de(largo)).map_err(|e| Fallo::from(e.en("búfer de una transferencia")))?;
                if let Datos::Salen(bytes) = p.datos {
                    b.copiar_a(0, bytes);
                }
                if tipo == TipoPunto::Isocrono && entrada {
                    // Los huecos de los paquetes cortos no pueden traer lo de otra transferencia.
                    b.limpiar();
                }
                bloque = Some(b);
                Vec::from([(b.bus, b.largo)])
            }
        };

        let destino = interruptor << trb::INTERRUPTOR_SHIFT;
        let mut trbs: Vec<Trb> = Vec::new();
        let mut td = Td {
            id: p.id,
            primero: 0,
            cantidad: 0,
            datos: bloque,
            largo,
            entrada,
            control: false,
            residuo: 0,
            corriente,
            largos: Vec::new(),
            paquetes: Vec::new(),
            trama: None,
        };
        match p.modo {
            Modo::Control(setup) => {
                td.control = true;
                let transferencia = if largo == 0 { 0 } else if entrada { 3 } else { 2 };
                trbs.push(Trb {
                    parametro: u64::from_le_bytes(setup),
                    estado: 8,
                    control: trb::tipo(trb::CONFIGURACION) | trb::IDT | (transferencia << 16),
                });
                if let Some(b) = bloque {
                    trbs.push(Trb {
                        parametro: b.bus,
                        estado: largo as u32,
                        control: trb::tipo(trb::DATOS) | if entrada { trb::ENTRADA | trb::ISP } else { 0 },
                    });
                }
                trbs.push(Trb {
                    parametro: 0,
                    estado: 0,
                    control: trb::tipo(trb::ESTADO) | trb::IOC | if largo == 0 || !entrada { trb::ENTRADA } else { 0 },
                });
            }
            Modo::Normal { vacio, .. } => {
                let vacio = vacio && !entrada && largo > 0 && largo as u32 % mps == 0;
                agregar_trozos(&mut trbs, &trozos(&tramos, 0, largo), trb::NORMAL, entrada, mps, version, destino);
                if vacio {
                    // El paquete vacío va en un trabajo aparte del anillo, que es el que avisa.
                    if let Some(t) = trbs.last_mut() {
                        t.control &= !trb::IOC;
                    }
                    trbs.push(Trb { parametro: tramos.first().map_or(0, |t| t.0), estado: destino, control: trb::tipo(trb::NORMAL) | trb::IOC });
                }
                if trbs.len() > 1 {
                    td.largos = trbs.iter().map(|t| t.estado & 0x1_ffff).collect();
                }
            }
            Modo::Isocrona { paquetes, trama } => {
                let comienzo = match trama {
                    Some(t) => match self.trama_isocrona(t) {
                        Ok(bits) => bits,
                        Err(f) => {
                            self.soltar(bloque);
                            return Err(f);
                        }
                    },
                    None => trb::SIA,
                };
                td.trama = trama;
                let rafaga = datos_nuevos.map_or(1, |n| u32::from(n.punto.rafaga.max(1)));
                let mut desplazamiento = 0u32;
                for (k, &mide) in paquetes.iter().enumerate() {
                    let desde = trbs.len();
                    agregar_trozos(&mut trbs, &trozos(&tramos, desplazamiento as usize, mide as usize), trb::ISOCRONO, entrada, mps, version, destino);
                    if let Some(t) = trbs.get_mut(desde) {
                        t.control |= rafagas(mide, mps, rafaga, velocidad, version) | if k == 0 { comienzo } else { trb::SIA };
                    }
                    if let Some(t) = trbs.last_mut()
                        && !sin_bei
                        && k + 1 != paquetes.len()
                        && (k + 1) % PAQUETES_POR_AVISO != 0
                    {
                        t.control |= trb::BEI;
                    }
                    td.paquetes.push(Paquete {
                        desde,
                        cantidad: trbs.len() - desde,
                        fin: PaqueteIsocrono { desplazamiento, largo: 0, bien: false },
                        listo: false,
                    });
                    desplazamiento = desplazamiento.saturating_add(mide);
                }
                td.largos = trbs.iter().map(|t| t.estado & 0x1_ffff).collect();
            }
        }

        let puesto = self.punto_mut(ranura, p.punto).map_err(Fallo::from).and_then(|ep| poner(ep, &trbs, td, corriente));
        match puesto {
            Ok(tocar) => {
                if tocar {
                    self.timbre(ranura, u32::from(dci_de(p.punto)) | (u32::from(corriente) << 16));
                }
                Ok(())
            }
            Err(f) => {
                self.soltar(bloque);
                Err(f)
            }
        }
    }

    fn soltar(&mut self, bloque: Option<Bloque>) {
        if let Some(b) = bloque {
            self.pool.liberar(b);
        }
    }

    /// Los bits de un TRB isócrono que empieza en la microtrama `t`.
    fn trama_isocrona(&self, t: u32) -> Result<u32, Fallo> {
        let ahora = self.mmio.leer32(self.rt + regs::MFINDEX) % VUELTA_MFINDEX;
        let faltan = (t % VUELTA_MFINDEX + VUELTA_MFINDEX - ahora) % VUELTA_MFINDEX;
        // Entre 1 y 895 ms por delante, que es lo que el controlador acepta.
        if !(8..=895 * 8).contains(&faltan) {
            return Err(argumento(format!("la microtrama {} ya pasó o está demasiado lejos (ahora es la {})", t, ahora)));
        }
        Ok(((t % VUELTA_MFINDEX) / 8) << trb::TRAMA_SHIFT)
    }

    /// Detiene un punto, le quita lo que tenía y lo deja listo, haya parado o no
    /// por un error. Devuelve los `id` de lo que ya no va a terminar.
    pub(super) fn vaciar(&mut self, ranura: u8, direccion: u8) -> R<Vec<u64>> {
        let dci = dci_de(direccion);
        let extra = (u32::from(ranura) << 24) | (u32::from(dci) << 16);
        let mut detenido = self.punto_mut(ranura, direccion)?.detenido;
        if !detenido {
            self.parar(ranura, direccion, 0)?;
            // Un error lo pudo parar mientras tanto: de ese estado se sale reiniciándolo.
            detenido = self.punto_mut(ranura, direccion)?.detenido;
        }
        if detenido {
            let r = self.comando("Reiniciar endpoint", trb::REINICIAR_ENDPOINT, 0, 0, extra)?;
            match r.codigo {
                codigo::EXITO => {}
                // Un error que no lo dejó en `Halted`: puede seguir corriendo.
                codigo::ERROR_ESTADO_CONTEXTO => self.parar(ranura, direccion, 0)?,
                otro => return Err(ErrorUsb::codigo(format!("Reiniciar endpoint (ranura {}, endpoint {})", ranura, dci), otro)),
            }
        }
        let ep = self.punto_mut(ranura, direccion)?;
        let punteros: Vec<(u32, u64)> = match &ep.corrientes {
            None => Vec::from([(0, ep.anillo.deq_actual())]),
            Some(c) => c.anillos.iter().zip(1u32..).map(|(a, n)| (n, a.deq_actual() | TIPO_CORRIENTE)).collect(),
        };
        for (corriente, deq) in punteros {
            // En las corrientes sin trabajo no hace falta.
            if corriente != 0 && !self.punto_mut(ranura, direccion)?.tds.iter().any(|t| u32::from(t.corriente) == corriente) {
                continue;
            }
            self.comando_ok("Fijar puntero de desencolado", trb::FIJAR_DEQUE, deq, corriente << 16, extra)?;
        }
        let ep = self.punto_mut(ranura, direccion)?;
        ep.detenido = false;
        ep.parado = false;
        ep.corto = None;
        let quitados: Vec<Td> = ep.tds.drain(..).collect();
        let ids = quitados.iter().map(|t| t.id).collect();
        for td in quitados {
            self.soltar(td.datos);
        }
        Ok(ids)
    }

    /// La orden de detener un punto. Uno que ya no corre no es un error.
    pub(super) fn parar(&mut self, ranura: u8, direccion: u8, extra: u32) -> R<()> {
        let dci = dci_de(direccion);
        let r = self.comando("Detener endpoint", trb::DETENER_ENDPOINT, 0, 0, extra | (u32::from(ranura) << 24) | (u32::from(dci) << 16))?;
        if r.codigo != codigo::EXITO && r.codigo != codigo::ERROR_ESTADO_CONTEXTO {
            return Err(ErrorUsb::codigo(format!("Detener endpoint (ranura {}, endpoint {})", ranura, dci), r.codigo));
        }
        Ok(())
    }

    /// Sigue con lo encolado en un punto parado.
    pub(super) fn seguir(&mut self, ranura: u8, direccion: u8) -> R<()> {
        let ep = self.punto_mut(ranura, direccion)?;
        ep.parado = false;
        let mut corrientes: Vec<u16> = ep.tds.iter().map(|t| t.corriente).collect();
        corrientes.sort_unstable();
        corrientes.dedup();
        for c in corrientes {
            self.timbre(ranura, u32::from(dci_de(direccion)) | (u32::from(c) << 16));
        }
        Ok(())
    }
}

/// Escribe un trabajo en su anillo; `true` si hay que tocar el timbre.
fn poner(ep: &mut Punto, trbs: &[Trb], mut td: Td, corriente: u16) -> Result<bool, Fallo> {
    let primero = ep.tds.iter().find(|t| t.corriente == corriente).map(|t| t.primero);
    let (parado, direccion) = (ep.parado, ep.direccion);
    let Some(anillo) = ep.anillo_de_mut(corriente) else {
        return Err(argumento(format!("el endpoint {:#04x} no tiene la corriente {}", direccion, corriente)));
    };
    if !anillo.caben(trbs.len(), primero) {
        return Err(if primero.is_some() {
            Fallo::nuevo(CausaFallo::Lleno, format!("el anillo del endpoint {:#04x} está lleno", direccion))
        } else {
            argumento(format!("la transferencia necesita {} TRB y no caben en el anillo", trbs.len()))
        });
    }
    td.primero = anillo.encolar(trbs);
    td.cantidad = trbs.len();
    ep.tds.push_back(td);
    Ok(!parado)
}

/// Agrega un trabajo del anillo: un TRB por trozo, encadenados; el último avisa.
fn agregar_trozos(trbs: &mut Vec<Trb>, trozos: &[(u64, u32)], tipo: u32, entrada: bool, mps: u32, version: u16, destino: u32) {
    let total: u32 = trozos.iter().map(|t| t.1).sum();
    let mut antes = 0u32;
    for (k, &(bus, n)) in trozos.iter().enumerate() {
        let ultimo = k + 1 == trozos.len();
        let quedan = if version < 0x100 {
            // Hasta 0.96, KiB con este incluido.
            (total - antes) >> 10
        } else if ultimo {
            0
        } else {
            total.div_ceil(mps) - (antes + n) / mps
        };
        antes += n;
        let tipo = if k == 0 { tipo } else { trb::NORMAL };
        trbs.push(Trb {
            parametro: bus,
            estado: n | (quedan.min(31) << trb::QUEDA_SHIFT) | destino,
            control: trb::tipo(tipo) | if ultimo { trb::IOC } else { trb::ENCADENAR } | if entrada { trb::ISP } else { 0 },
        });
    }
}

/// `TBC` y `TLBPC` de un paquete isócrono: sus ráfagas, y lo que lleva la última.
fn rafagas(mide: u32, mps: u32, rafaga: u32, velocidad: Velocidad, version: u16) -> u32 {
    if version < 0x100 {
        return 0;
    }
    let paquetes = mide.div_ceil(mps).max(1);
    let (cuantas, ultima) = if velocidad >= Velocidad::Super {
        (paquetes.div_ceil(rafaga) - 1, (paquetes - 1) % rafaga)
    } else {
        (0, paquetes - 1)
    };
    (cuantas.min(3) << trb::RAFAGAS_SHIFT) | (ultima.min(15) << trb::ULTIMA_RAFAGA_SHIFT)
}

/// Anota el evento de un TRB en su paquete; `true` si con él terminaron todos.
/// Los paquetes de antes que no avisaron se perdieron.
fn anotar_paquete(td: &mut Td, trb_n: usize, cod: u8, residuo: u32) -> bool {
    let Some(k) = td.paquetes.iter().position(|p| trb_n < p.desde + p.cantidad) else { return false };
    let total = td.paquetes.len();
    let p = &mut td.paquetes[k];
    if !p.listo {
        let ultimo = trb_n + 1 == p.desde + p.cantidad;
        if cod == codigo::EXITO && !ultimo {
            return false;
        }
        let antes: u32 = td.largos.iter().take(trb_n).skip(p.desde).sum();
        let este = td.largos.get(trb_n).copied().unwrap_or(0);
        p.fin.bien = matches!(cod, codigo::EXITO | codigo::PAQUETE_CORTO);
        p.fin.largo = if cod == codigo::SERVICIO_PERDIDO { 0 } else { antes + este.saturating_sub(residuo) };
        p.listo = true;
    }
    k + 1 == total
}
