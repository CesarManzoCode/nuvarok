//! Transferencias: lo que se encola en los anillos de los endpoints, cómo
//! terminan (eventos de transferencia) y cómo se recupera un endpoint
//! detenido por un error.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};

use super::anillo::Trb;
use super::regs::{self, codigo, trb};
use super::{CompletadaRanura, Controlador, Endpoint, Periodica, Td, pausa_us};
use crate::clases::Completada;
use crate::descriptores::SolicitudControl;
use crate::dma::Bloque;
use crate::error::{Causa, ErrorUsb, R};

/// Intentos seguidos con error tras los que una transferencia periódica se
/// abandona.
const MAX_ERRORES_PERIODICA: u8 = 5;
/// Plazo de una transferencia de control.
const PLAZO_CONTROL: Duracion = Duracion::desde_ms(3000);

fn alineacion_de(largo: usize) -> usize {
    largo.max(1).next_power_of_two().clamp(64, 65536)
}

impl Controlador {
    fn endpoint_mut(&mut self, ranura: u8, dci: u8) -> Option<&mut Endpoint> {
        self.ranuras.get_mut(usize::from(ranura))?.as_mut()?.eps.get_mut(usize::from(dci))?.as_mut()
    }

    /// Una transferencia terminó (o falló) según el controlador.
    pub fn evento_transferencia(&mut self, t: Trb) {
        let ranura = t.ranura();
        let dci = t.endpoint();
        let cod = t.codigo();
        let exito = cod == codigo::EXITO || cod == codigo::PAQUETE_CORTO;
        let detenido_por_orden = matches!(
            cod,
            codigo::DETENIDO | codigo::DETENIDO_LARGO_INVALIDO | codigo::DETENIDO_PAQUETE_CORTO | codigo::COMANDO_ABORTADO
        );
        let Some(Some(dev)) = self.ranuras.get_mut(usize::from(ranura)) else {
            crate::nota!("{}: evento de transferencia de la ranura {} que no existe (código {})", self.nombre, ranura, cod);
            return;
        };
        let Some(Some(ep)) = dev.eps.get_mut(usize::from(dci)) else {
            crate::nota!("{}: evento de transferencia del endpoint {} de la ranura {} que no existe (código {})", self.nombre, dci, ranura, cod);
            return;
        };
        let indice = ep.anillo.indice_de(t.parametro);
        let posicion = match indice {
            Some(i) => ep.tds.iter().position(|td| ep.anillo.distancia(td.primero, i) < td.cantidad),
            None if detenido_por_orden && !ep.tds.is_empty() => Some(0),
            None => None,
        };
        let Some(posicion) = posicion else {
            crate::nota!(
                "{}: evento de transferencia sin trabajo pendiente (ranura {}, endpoint {}, TRB {:#x}, código {} {})",
                self.nombre,
                ranura,
                dci,
                t.parametro,
                cod,
                regs::nombre_codigo(cod)
            );
            return;
        };
        let es_ultimo = indice == Some(ep.tds[posicion].ultimo);
        if exito && !es_ultimo {
            if cod == codigo::PAQUETE_CORTO {
                ep.tds[posicion].residuo = Some(t.residuo());
            }
            return;
        }
        // Los trabajos anteriores que no avisaron se descartan.
        let descartados: Vec<Td> = ep.tds.drain(..posicion).collect();
        let Some(td) = ep.tds.pop_front() else { return };
        let mut rearmar: Vec<Bloque> = Vec::new();
        for d in descartados {
            match d.datos {
                Some(b) if d.periodica => rearmar.push(b),
                Some(b) => self.pool.liberar(b),
                None => {}
            }
        }
        let residuo = if td.cantidad == 1 { t.residuo() } else { td.residuo.unwrap_or(0) } as usize;
        let transferidos = td.largo.saturating_sub(residuo);
        let mut datos = Vec::new();
        if td.entrada && exito {
            if let Some(b) = td.datos {
                datos = b.a_vec(transferidos);
            }
        }
        if let (Some(b), false) = (td.datos, td.periodica) {
            self.pool.liberar(b);
        }
        let direccion = ep.direccion;
        let periodica = td.periodica;
        let halt = !exito && !detenido_por_orden;
        if halt {
            ep.detenido = true;
            ep.errores = ep.errores.saturating_add(1);
        } else if exito {
            ep.errores = 0;
        }
        self.completadas.push_back(CompletadaRanura {
            ranura,
            dci,
            completada: Completada { endpoint: direccion, id: td.etiqueta, codigo: cod, datos, transferidos },
        });
        if halt {
            if !self.recuperar.contains(&(ranura, dci)) {
                self.recuperar.push((ranura, dci));
            }
        } else if exito && periodica {
            rearmar.extend(td.datos);
            for b in rearmar {
                if let Err(e) = self.encolar_periodica(ranura, dci, b) {
                    crate::nota!("{}: no se pudo rearmar la transferencia periódica: {}", self.nombre, e);
                }
            }
        }
    }

    /// Escribe un trabajo en el anillo del endpoint y toca el timbre.
    fn encolar_td(
        &mut self,
        ranura: u8,
        dci: u8,
        trbs: &[Trb],
        datos: Option<Bloque>,
        largo: usize,
        entrada: bool,
        periodica: bool,
        etiqueta: Option<u64>,
    ) -> R<u64> {
        let id = self.nuevo_td();
        let ep = self
            .endpoint_mut(ranura, dci)
            .ok_or_else(|| ErrorUsb::nuevo(format!("encolar en la ranura {} endpoint {}", ranura, dci), Causa::Desconectado))?;
        if ep.detenido {
            return Err(ErrorUsb::nuevo(format!("encolar en el endpoint {} de la ranura {}: detenido por un error", dci, ranura), Causa::Descriptor));
        }
        let primero = ep.anillo.encolar(trbs);
        ep.tds.push_back(Td {
            id,
            etiqueta: etiqueta.unwrap_or(id),
            primero,
            cantidad: trbs.len(),
            ultimo: primero + trbs.len() - 1,
            datos,
            largo,
            entrada,
            residuo: None,
            periodica,
        });
        self.timbre(ranura, u32::from(dci));
        Ok(id)
    }

    /// Una transferencia de control en el endpoint 0 de la ranura; espera su
    /// fin. En una de entrada devuelve lo recibido.
    pub fn control(&mut self, ranura: u8, s: SolicitudControl, salida: &[u8], max_entrada: usize) -> R<Vec<u8>> {
        let entrada = s.es_entrada();
        let largo = if entrada { max_entrada } else { salida.len() };
        if largo > 0xffff {
            return Err(ErrorUsb::nuevo("transferencia de control de más de 64 KiB", Causa::NoSoportado));
        }
        let datos = if largo > 0 {
            let b = self.pool.reservar(largo, alineacion_de(largo)).map_err(|e| e.en("búfer de control"))?;
            if !entrada {
                b.copiar_a(0, salida);
            }
            Some(b)
        } else {
            None
        };
        let transferencia = if largo == 0 { 0 } else if entrada { 3 } else { 2 };
        let mut trbs = Vec::with_capacity(3);
        trbs.push(Trb {
            parametro: s.a_u64(largo as u16),
            estado: 8,
            control: trb::tipo(trb::CONFIGURACION) | trb::IDT | (transferencia << 16),
        });
        if let Some(b) = datos {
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
        let id = match self.encolar_td(ranura, 1, &trbs, datos, largo, entrada, false, None) {
            Ok(id) => id,
            Err(e) => {
                if let Some(b) = datos {
                    self.pool.liberar(b);
                }
                return Err(e);
            }
        };
        let limite = Instante::ahora().mas(PLAZO_CONTROL);
        let c = loop {
            self.procesar_eventos();
            if let Some(p) = self.completadas.iter().position(|c| c.ranura == ranura && c.dci == 1 && c.completada.id == id) {
                if let Some(c) = self.completadas.remove(p) {
                    break c.completada;
                }
            }
            if self.muerto {
                return Err(ErrorUsb::nuevo("transferencia de control", Causa::Muerto));
            }
            if !matches!(self.ranuras.get(usize::from(ranura)), Some(Some(_))) {
                return Err(ErrorUsb::nuevo("transferencia de control", Causa::Desconectado));
            }
            if limite.vencido() {
                // El trabajo sigue en el anillo: sin sacarlo, el endpoint 0 no atendería ninguna otra (E-170).
                if let Err(e) = self.vaciar_endpoint(ranura, 1) {
                    crate::nota!("{}: no se pudo sacar la transferencia de control vencida de la ranura {}: {}", self.nombre, ranura, e);
                }
                return Err(ErrorUsb::plazo(format!(
                    "transferencia de control (tipo {:#04x}, solicitud {:#04x}, valor {:#06x}, índice {:#06x}, largo {}) sin respuesta en 3 s",
                    s.tipo, s.solicitud, s.valor, s.indice, largo
                )));
            }
            pausa_us(100);
        };
        match c.codigo {
            codigo::EXITO | codigo::PAQUETE_CORTO => Ok(c.datos),
            otro => {
                if self.recuperar.contains(&(ranura, 1)) {
                    if let Err(e) = self.recuperar_endpoint(ranura, 1) {
                        crate::nota!("{}: no se pudo recuperar el endpoint 0 de la ranura {}: {}", self.nombre, ranura, e);
                    }
                }
                Err(ErrorUsb::codigo(
                    format!(
                        "transferencia de control (tipo {:#04x}, solicitud {:#04x}, valor {:#06x}, índice {:#06x}, largo {})",
                        s.tipo, s.solicitud, s.valor, s.indice, largo
                    ),
                    otro,
                ))
            }
        }
    }

    /// Saca a un endpoint del estado detenido: reinicia el endpoint y le
    /// quita lo que tenía en el anillo.
    pub fn recuperar_endpoint(&mut self, ranura: u8, dci: u8) -> R<()> {
        self.recuperar.retain(|&(r, d)| !(r == ranura && d == dci));
        let extra = (u32::from(ranura) << 24) | (u32::from(dci) << 16);
        let r = self.comando("Reiniciar endpoint", trb::REINICIAR_ENDPOINT, 0, 0, extra)?;
        if r.codigo != codigo::EXITO && r.codigo != codigo::ERROR_ESTADO_CONTEXTO {
            return Err(ErrorUsb::codigo(format!("Reiniciar endpoint (ranura {}, endpoint {})", ranura, dci), r.codigo));
        }
        let deq = self
            .endpoint_mut(ranura, dci)
            .map(|ep| ep.anillo.deq_actual())
            .ok_or_else(|| ErrorUsb::nuevo("recuperar un endpoint que ya no está", Causa::Desconectado))?;
        self.comando_ok("Fijar puntero de desencolado", trb::FIJAR_DEQUE, deq, 0, extra)?;
        let mut liberar = Vec::new();
        if let Some(ep) = self.endpoint_mut(ranura, dci) {
            ep.detenido = false;
            for td in ep.tds.drain(..) {
                if let (Some(b), false) = (td.datos, td.periodica) {
                    liberar.push(b);
                }
            }
        }
        for b in liberar {
            self.pool.liberar(b);
        }
        Ok(())
    }

    /// Recupera un endpoint detenido y, si era periódico, lo rearma (salvo
    /// que ya haya fallado demasiadas veces seguidas).
    pub fn recuperar_y_rearmar(&mut self, ranura: u8, dci: u8) {
        let nombre = self.nombre.clone();
        if let Err(e) = self.recuperar_endpoint(ranura, dci) {
            crate::error!("{}: ranura {} endpoint {}: {}", nombre, ranura, dci, e);
            return;
        }
        let (periodica, errores) = match self.endpoint_mut(ranura, dci) {
            Some(ep) => (ep.periodica.is_some(), ep.errores),
            None => return,
        };
        if periodica {
            if errores < MAX_ERRORES_PERIODICA {
                if let Err(e) = self.rearmar_periodica(ranura, dci) {
                    crate::nota!("{}: no se pudo rearmar el endpoint {} de la ranura {}: {}", nombre, dci, ranura, e);
                }
            } else {
                crate::error!(
                    "{}: el endpoint {} de la ranura {} falló {} veces seguidas; se deja de leer",
                    nombre,
                    dci,
                    ranura,
                    errores
                );
            }
        }
    }

    /// Arma todas las transferencias periódicas del endpoint, que no tiene
    /// ninguna en el anillo.
    fn rearmar_periodica(&mut self, ranura: u8, dci: u8) -> R<()> {
        let buferes = match self.endpoint_mut(ranura, dci).and_then(|ep| ep.periodica.as_ref()) {
            Some(p) => p.buferes.clone(),
            None => return Ok(()),
        };
        for b in buferes {
            self.encolar_periodica(ranura, dci, b)?;
        }
        Ok(())
    }

    /// Arma la transferencia periódica de un búfer (nada si ya se canceló).
    fn encolar_periodica(&mut self, ranura: u8, dci: u8, buffer: Bloque) -> R<()> {
        let largo = match self.endpoint_mut(ranura, dci).and_then(|ep| ep.periodica.as_ref()) {
            Some(p) => p.largo,
            None => return Ok(()),
        };
        let t = Trb { parametro: buffer.bus, estado: largo as u32, control: trb::tipo(trb::NORMAL) | trb::IOC | trb::ISP };
        self.encolar_td(ranura, dci, &[t], Some(buffer), largo, true, true, Some(0))?;
        Ok(())
    }

    pub fn dci_de(&self, ranura: u8, direccion: u8) -> R<u8> {
        let dev = self
            .ranuras
            .get(usize::from(ranura))
            .and_then(|d| d.as_ref())
            .ok_or_else(|| ErrorUsb::nuevo("endpoint de un aparato que ya no está", Causa::Desconectado))?;
        dev.eps
            .iter()
            .flatten()
            .find(|e| e.direccion == direccion && e.dci != 1)
            .map(|e| e.dci)
            .ok_or_else(|| ErrorUsb::nuevo(format!("el endpoint {:#04x} no está configurado", direccion), Causa::NoSoportado))
    }

    /// Deja armadas hasta `cuantas` transferencias de entrada que se rearman
    /// solas; de la segunda en adelante, solo si queda libre más de la mitad
    /// de la memoria DMA.
    pub fn armar_periodica(&mut self, ranura: u8, direccion: u8, largo: usize, cuantas: usize) -> R<()> {
        let dci = self.dci_de(ranura, direccion)?;
        let primero = self.pool.reservar(largo, alineacion_de(largo)).map_err(|e| e.en("búfer de transferencia periódica"))?;
        let mut buferes = Vec::from([primero]);
        while buferes.len() < cuantas && self.pool.libre() > self.pool.largo() / 2 {
            match self.pool.reservar(largo, alineacion_de(largo)) {
                Ok(b) => buferes.push(b),
                Err(_) => break,
            }
        }
        match self.endpoint_mut(ranura, dci) {
            // Quien la arma empieza de nuevo: los errores de antes no cuentan (E-171).
            Some(ep) if ep.periodica.is_none() && ep.entrada => {
                ep.periodica = Some(Periodica { buferes, largo });
                ep.errores = 0;
            }
            _ => {
                for b in buferes {
                    self.pool.liberar(b);
                }
                return Err(ErrorUsb::nuevo(
                    format!("el endpoint {:#04x} no es de entrada o ya tiene una transferencia periódica", direccion),
                    Causa::NoSoportado,
                ));
            }
        }
        self.rearmar_periodica(ranura, dci)
    }

    /// Arma una transferencia de salida.
    pub fn enviar(&mut self, ranura: u8, direccion: u8, datos: &[u8], id: u64) -> R<()> {
        let dci = self.dci_de(ranura, direccion)?;
        if datos.len() > 65536 {
            return Err(ErrorUsb::nuevo("transferencia de salida de más de 64 KiB", Causa::NoSoportado));
        }
        let b = self.pool.reservar_sin_limpiar(datos.len(), alineacion_de(datos.len())).map_err(|e| e.en("búfer de salida"))?;
        b.copiar_a(0, datos);
        let t = Trb {
            parametro: b.bus,
            estado: datos.len() as u32,
            control: trb::tipo(trb::NORMAL) | trb::IOC,
        };
        match self.encolar_td(ranura, dci, &[t], Some(b), datos.len(), false, false, Some(id)) {
            Ok(_) => Ok(()),
            Err(e) => {
                self.pool.liberar(b);
                Err(e)
            }
        }
    }

    /// Arma una transferencia de entrada, una vez.
    pub fn recibir(&mut self, ranura: u8, direccion: u8, largo: usize, id: u64) -> R<()> {
        let dci = self.dci_de(ranura, direccion)?;
        if largo == 0 || largo > 65536 {
            return Err(ErrorUsb::nuevo("transferencia de entrada vacía o de más de 64 KiB", Causa::NoSoportado));
        }
        let b = self.pool.reservar_sin_limpiar(largo, alineacion_de(largo)).map_err(|e| e.en("búfer de entrada"))?;
        let t = Trb { parametro: b.bus, estado: largo as u32, control: trb::tipo(trb::NORMAL) | trb::IOC | trb::ISP };
        match self.encolar_td(ranura, dci, &[t], Some(b), largo, true, false, Some(id)) {
            Ok(_) => Ok(()),
            Err(e) => {
                self.pool.liberar(b);
                Err(e)
            }
        }
    }

    /// Cancela lo armado en un endpoint: lo detiene, descarta sus trabajos y
    /// deja de rearmar la periódica.
    pub fn cancelar(&mut self, ranura: u8, direccion: u8) -> R<()> {
        let dci = self.dci_de(ranura, direccion)?;
        // Sin `periodica`, lo que termine mientras se detiene no se rearma. Sus
        // búferes se sueltan cuando el controlador ya no los usa; si no se pudo
        // detener, no se sueltan.
        let periodica = self.endpoint_mut(ranura, dci).and_then(|ep| ep.periodica.take());
        self.vaciar_endpoint(ranura, dci)?;
        for b in periodica.into_iter().flat_map(|p| p.buferes) {
            self.pool.liberar(b);
        }
        Ok(())
    }

    /// Detiene un endpoint y le quita lo que tenía en el anillo, sin que nadie reciba su fin.
    fn vaciar_endpoint(&mut self, ranura: u8, dci: u8) -> R<()> {
        let extra = (u32::from(ranura) << 24) | (u32::from(dci) << 16);
        let r = self.comando("Detener endpoint", trb::DETENER_ENDPOINT, 0, 0, extra)?;
        if r.codigo != codigo::EXITO && r.codigo != codigo::ERROR_ESTADO_CONTEXTO {
            return Err(ErrorUsb::codigo(format!("Detener endpoint (ranura {}, endpoint {})", ranura, dci), r.codigo));
        }
        if self.endpoint_mut(ranura, dci).is_some_and(|ep| ep.detenido) {
            // Un error lo paró antes: de ese estado se sale reiniciándolo.
            self.recuperar_endpoint(ranura, dci)?;
            self.completadas.retain(|c| !(c.ranura == ranura && c.dci == dci));
            return Ok(());
        }
        let deq = self
            .endpoint_mut(ranura, dci)
            .map(|ep| ep.anillo.deq_actual())
            .ok_or_else(|| ErrorUsb::nuevo("cancelar en un endpoint que ya no está", Causa::Desconectado))?;
        self.comando_ok("Fijar puntero de desencolado", trb::FIJAR_DEQUE, deq, 0, extra)?;
        let mut liberar = Vec::new();
        if let Some(ep) = self.endpoint_mut(ranura, dci) {
            for td in ep.tds.drain(..) {
                if let (Some(b), false) = (td.datos, td.periodica) {
                    liberar.push(b);
                }
            }
        }
        for b in liberar {
            self.pool.liberar(b);
        }
        self.completadas.retain(|c| !(c.ranura == ranura && c.dci == dci));
        Ok(())
    }
}
