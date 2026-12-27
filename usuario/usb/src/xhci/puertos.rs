//! Puertos raíz: reinicio, suspensión, ahorro de energía y modos de prueba.
//!
//! Regla de oro de `PORTSC`: nunca se escribe el valor leído. Se escribe
//! `portsc::NEUTRO` (lo que se conserva) más lo que se quiere pedir y los
//! bits de cambio que se quieren borrar; así no se toca por accidente
//! «puerto habilitado» (escribir 1 lo deshabilita) ni el reinicio.

use alloc::format;
use alloc::string::String;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::usb::{Enlace, EstadoPuerto, Lpm, Prueba, PuertoRaiz, VelocidadEnlace, cambio};

use super::rarezas::Rareza;
use super::regs::{self, cmd, hcc1, nombre_enlace, pmsc2, portsc, protocolo2, sts, trb};
use super::{Xhci, pausa_ms};
use crate::error::{Causa, ErrorUsb, R};

/// Los bits de `PORTSC` de cada cambio.
const CAMBIOS: [(u32, u32); 6] = [
    (cambio::CONEXION, portsc::CAMBIO_CONEXION),
    (cambio::HABILITADO, portsc::CAMBIO_HABILITADO),
    (cambio::ENLACE, portsc::CAMBIO_ENLACE),
    (cambio::SOBRECORRIENTE, portsc::CAMBIO_SOBRECORRIENTE),
    (cambio::REINICIO, portsc::CAMBIO_REINICIO | portsc::CAMBIO_REINICIO_CALIENTE),
    (cambio::CONFIGURACION, portsc::CAMBIO_CONFIGURACION),
];

fn enlace_de(v: u32) -> u32 {
    (v & portsc::ENLACE_MASCARA) >> portsc::ENLACE_SHIFT
}

impl Xhci {
    /// Borra los bits de cambio que estén levantados en el puerto.
    fn borrar_cambios_puerto(&self, numero: u8) -> u32 {
        let v = self.leer_puerto(numero);
        if v != u32::MAX && v & portsc::CAMBIOS != 0 {
            self.escribir_puerto(numero, (v & portsc::NEUTRO) | (v & portsc::CAMBIOS));
        }
        v
    }

    fn es_usb3(&self, numero: u8) -> R<bool> {
        match self.puertos.iter().find(|p| p.numero == numero) {
            Some(p) => Ok(p.usb3),
            None => Err(ErrorUsb::nuevo(format!("no hay un puerto {}", numero), Causa::Descriptor)),
        }
    }

    /// El `PORTSC`; todo unos es un controlador que ya no está.
    fn puerto_vivo(&mut self, numero: u8) -> R<u32> {
        self.es_usb3(numero)?;
        let v = self.leer_puerto(numero);
        if v == u32::MAX {
            self.morir(format!("PORTSC del puerto {} lee todo unos", numero));
            return Err(ErrorUsb::nuevo(format!("puerto {}", numero), Causa::Muerto));
        }
        Ok(v)
    }

    pub(super) fn lista_puertos(&self) -> alloc::vec::Vec<PuertoRaiz> {
        self.puertos
            .iter()
            .map(|p| {
                let propios = self.protocolos.get(p.protocolo).map_or(0, |q| q.propios);
                PuertoRaiz {
                    numero: p.numero,
                    usb3: p.usb3,
                    fijo: self.leer_puerto(p.numero) & portsc::NO_REMOVIBLE != 0,
                    con_energia: self.hcc1 & hcc1::PPC != 0,
                    l1: !p.usb3 && propios & protocolo2::HLC != 0,
                    u1u2: p.usb3 && self.rarezas.tiene(Rareza::AhorroUsb3),
                }
            })
            .collect()
    }

    pub(super) fn estado_de(&mut self, numero: u8) -> R<EstadoPuerto> {
        let v = self.puerto_vivo(numero)?;
        let enlace = match enlace_de(v) {
            portsc::ENLACE_U0 => Enlace::U0,
            portsc::ENLACE_U1 => Enlace::U1,
            portsc::ENLACE_U2 => Enlace::U2,
            portsc::ENLACE_U3 => Enlace::U3,
            portsc::ENLACE_DESHABILITADO => Enlace::Deshabilitado,
            portsc::ENLACE_RX_DETECT => Enlace::Buscando,
            portsc::ENLACE_INACTIVO => Enlace::Inactivo,
            portsc::ENLACE_SONDEO | portsc::ENLACE_RECUPERACION | portsc::ENLACE_REINICIO => Enlace::Entrenando,
            portsc::ENLACE_CUMPLIMIENTO => Enlace::Cumplimiento,
            portsc::ENLACE_REANUDANDO => Enlace::Reanudando,
            _ => Enlace::Otro,
        };
        Ok(EstadoPuerto {
            conectado: v & portsc::CONECTADO != 0,
            habilitado: v & portsc::HABILITADO != 0,
            energia: v & portsc::ENERGIA != 0,
            sobrecorriente: v & portsc::SOBRECORRIENTE != 0,
            enlace,
            cambios: CAMBIOS.iter().filter(|(_, bits)| v & bits != 0).fold(0u32, |c, (bit, _)| c | bit),
            bruto: v,
        })
    }

    pub(super) fn borrar_esos_cambios(&mut self, numero: u8, cambios: u32) -> R<()> {
        let v = self.puerto_vivo(numero)?;
        let bits = CAMBIOS.iter().filter(|(bit, _)| cambios & bit != 0).fold(0u32, |b, (_, bits)| b | bits) & v;
        if bits != 0 {
            self.escribir_puerto(numero, (v & portsc::NEUTRO) | bits);
        }
        Ok(())
    }

    /// Escribe el puerto conservando lo suyo, con `poner` de más.
    fn pedir_puerto(&mut self, numero: u8, poner: u32) -> R<()> {
        let v = self.puerto_vivo(numero)?;
        self.escribir_puerto(numero, (v & portsc::NEUTRO) | poner);
        Ok(())
    }

    pub(super) fn dar_energia(&mut self, numero: u8, encender: bool) -> R<()> {
        if self.hcc1 & hcc1::PPC == 0 {
            return Err(ErrorUsb::nuevo("cortar la corriente de un puerto en este controlador", Causa::NoSoportado));
        }
        let v = self.puerto_vivo(numero)?;
        let base = v & portsc::NEUTRO & !portsc::ENERGIA;
        self.escribir_puerto(numero, base | if encender { portsc::ENERGIA } else { 0 });
        Ok(())
    }

    pub(super) fn deshabilitar(&mut self, numero: u8) -> R<()> {
        // Es el único lugar donde se escribe este bit: así se deshabilita.
        self.pedir_puerto(numero, portsc::HABILITADO)
    }

    fn pedir_enlace(&mut self, numero: u8, enlace: u32) -> R<()> {
        self.pedir_puerto(numero, portsc::ESCRIBIR_ENLACE | (enlace << portsc::ENLACE_SHIFT))
    }

    fn esperar_enlace(&mut self, numero: u8, enlace: u32, ms: u64, que: &str) -> R<()> {
        self.esperar_puerto(numero, ms, que, |v| enlace_de(v) == enlace)?;
        let v = self.puerto_vivo(numero)?;
        self.escribir_puerto(numero, (v & portsc::NEUTRO) | (v & portsc::CAMBIO_ENLACE));
        Ok(())
    }

    pub(super) fn dormir_puerto(&mut self, numero: u8, despertar: bool) -> R<()> {
        let v = self.puerto_vivo(numero)?;
        if v & portsc::HABILITADO == 0 {
            return Err(ErrorUsb::nuevo(format!("suspender el puerto {}, que no está habilitado", numero), Causa::Desconectado));
        }
        if enlace_de(v) == portsc::ENLACE_U3 {
            return Ok(());
        }
        if despertar && self.es_usb3(numero)? {
            // Un aparato de USB 3 lo pide con un aviso propio.
            self.escribir_op(regs::OP_DNCTRL, self.leer_op(regs::OP_DNCTRL) | regs::DNCTRL_DESPERTAR);
        }
        self.pedir_enlace(numero, portsc::ENLACE_U3)?;
        self.esperar_enlace(numero, portsc::ENLACE_U3, 100, "pasar a U3")
    }

    pub(super) fn reanudar_enlace(&mut self, numero: u8) -> R<()> {
        let v = self.puerto_vivo(numero)?;
        if !self.es_usb3(numero)? {
            match enlace_de(v) {
                portsc::ENLACE_U0 => return Ok(()),
                // Lo pidió el aparato: la señal ya está puesta.
                portsc::ENLACE_REANUDANDO => {}
                _ => self.pedir_enlace(numero, portsc::ENLACE_REANUDANDO)?,
            }
            // La señal de reanudar dura al menos 20 ms (USB 2.0, 7.1.7.7).
            pausa_ms(25);
        }
        self.pedir_enlace(numero, portsc::ENLACE_U0)?;
        self.esperar_enlace(numero, portsc::ENLACE_U0, 200, "volver a U0")?;
        // Lo que tarda el aparato en atender tras reanudar.
        pausa_ms(10);
        Ok(())
    }

    pub(super) fn ahorro(&mut self, numero: u8, ranura: u8, lpm: Lpm) -> R<()> {
        self.puerto_vivo(numero)?;
        let pmsc = self.registros_puerto(numero) + regs::PUERTO_PMSC;
        let puerto = self.lista_puertos().into_iter().find(|p| p.numero == numero).unwrap_or_default();
        if puerto.usb3 {
            if !puerto.u1u2 && (lpm.u1_us, lpm.u2_256us) != (0, 0) {
                return Err(ErrorUsb::nuevo("U1 y U2 en este controlador", Causa::NoSoportado));
            }
            let v = self.mmio.leer32(pmsc) & !0xffff;
            self.mmio.escribir32(pmsc, v | u32::from(lpm.u1_us.min(127)) | (u32::from(lpm.u2_256us.min(254)) << 8));
            return Ok(());
        }
        // Se apaga antes de cambiar nada.
        self.mmio.escribir32(pmsc, self.mmio.leer32(pmsc) & !pmsc2::AUTOMATICO);
        let Some(besl) = lpm.l1 else { return Ok(()) };
        if !puerto.l1 {
            return Err(ErrorUsb::nuevo("L1 en este controlador", Causa::NoSoportado));
        }
        let besl = u32::from(besl.min(15));
        let hlpmc = self.registros_puerto(numero) + regs::PUERTO_HLPMC;
        // 512 µs sin tráfico antes de pasar a L1.
        self.mmio.escribir32(hlpmc, (2 << pmsc2::ESPERA_L1_SHIFT) | (besl << pmsc2::BESLD_SHIFT));
        let v = (besl << pmsc2::BESL_SHIFT) | (u32::from(ranura) << pmsc2::RANURA_SHIFT) | if lpm.despertar { pmsc2::DESPERTAR } else { 0 };
        self.mmio.escribir32(pmsc, v);
        self.mmio.escribir32(pmsc, v | pmsc2::AUTOMATICO);
        Ok(())
    }

    /// Deja un puerto USB 2 en un modo de prueba (xHCI 1.2, 4.19.6): sin
    /// ranuras, con todos los puertos sin corriente y el controlador detenido.
    pub(super) fn probar(&mut self, numero: u8, prueba: Prueba) -> R<()> {
        if self.es_usb3(numero)? {
            return Err(ErrorUsb::nuevo("los modos de prueba en un puerto USB 3", Causa::NoSoportado));
        }
        for r in 1..=self.max_ranuras {
            self.soltar_ranura(r);
        }
        for k in 0..self.puertos.len() {
            let n = self.puertos[k].numero;
            let v = self.leer_puerto(n);
            self.escribir_puerto(n, v & portsc::NEUTRO & !portsc::ENERGIA);
        }
        self.en_marcha = false;
        self.escribir_op(regs::OP_CMD, self.leer_op(regs::OP_CMD) & !(cmd::EJECUTAR | cmd::INTE));
        self.esperar_bits(regs::OP_STS, sts::DETENIDO, sts::DETENIDO, 500, "detener el controlador para una prueba")?;
        let modo = match prueba {
            Prueba::J => 1,
            Prueba::K => 2,
            Prueba::Se0Nak => 3,
            Prueba::Paquete => 4,
            Prueba::ForzarHabilitado => 5,
        };
        let pmsc = self.registros_puerto(numero) + regs::PUERTO_PMSC;
        self.mmio.escribir32(pmsc, (self.mmio.leer32(pmsc) & 0x0fff_ffff) | (modo << 28));
        if prueba == Prueba::ForzarHabilitado {
            self.escribir_op(regs::OP_CMD, self.leer_op(regs::OP_CMD) | cmd::EJECUTAR);
            self.esperar_bits(regs::OP_STS, sts::DETENIDO, 0, 500, "que corra durante la prueba")?;
        }
        self.morir(String::from("está en un modo de prueba"));
        Ok(())
    }

    /// Lo periódico tomado en un puerto raíz, en milésimas.
    pub(super) fn medir_ocupacion(&mut self, numero: u8) -> R<u32> {
        // La velocidad de la que se pregunta: la mayor del puerto.
        let velocidad = if self.es_usb3(numero)? { 4u32 } else { 3 };
        let b = self.pool.reservar(usize::from(self.max_puertos) + 1, 4096)?;
        let r = self.comando_ok("Leer ancho de banda", trb::ANCHO_DE_PUERTO, b.bus, 0, velocidad << 16);
        let libre = b.a_vec(usize::from(numero) + 1).pop().unwrap_or(0);
        self.pool.liberar(b);
        r?;
        Ok(1000 - u32::from(libre.min(100)) * 10)
    }

    /// Deja el puerto habilitado y dice su velocidad.
    pub(super) fn preparar_puerto(&mut self, numero: u8, asentar: bool) -> R<VelocidadEnlace> {
        if self.es_usb3(numero)? { self.preparar_usb3(numero)? } else { self.preparar_usb2(numero, asentar)? };
        let v = self.leer_puerto(numero);
        if v & portsc::CONECTADO == 0 {
            return Err(ErrorUsb::nuevo(format!("puerto {}", numero), Causa::Desconectado));
        }
        if v & portsc::HABILITADO == 0 {
            return Err(ErrorUsb::nuevo(
                format!("puerto {} no quedó habilitado (PORTSC {:#010x}, enlace {})", numero, v, nombre_enlace(enlace_de(v))),
                Causa::Plazo,
            ));
        }
        let raw = ((v & portsc::VELOCIDAD_MASCARA) >> portsc::VELOCIDAD_SHIFT) as u8;
        let enlace = self
            .velocidad_de(numero, raw)
            .ok_or_else(|| ErrorUsb::descriptor(format!("puerto {} habilitado sin velocidad (PORTSC {:#010x})", numero, v)))?;
        crate::nota!(
            "{}: puerto {} habilitado a {} (identificador {}, PORTSC {:#010x})",
            self.nombre,
            numero,
            crate::nucleo::nombre_velocidad(enlace.velocidad),
            raw,
            v
        );
        Ok(enlace)
    }

    fn preparar_usb2(&mut self, numero: u8, asentar: bool) -> R<()> {
        // Que la conexión se asiente (debounce de 100 ms).
        if asentar {
            pausa_ms(100);
        }
        let v = self.borrar_cambios_puerto(numero);
        if v & portsc::CONECTADO == 0 {
            return Err(ErrorUsb::nuevo(format!("puerto {}", numero), Causa::Desconectado));
        }
        self.escribir_puerto(numero, (v & portsc::NEUTRO) | portsc::REINICIO);
        self.esperar_puerto(numero, 600, "reinicio del puerto USB 2", |v| v & portsc::CAMBIO_REINICIO != 0)?;
        self.borrar_cambios_puerto(numero);
        // Tiempo de recuperación tras el reinicio.
        pausa_ms(20);
        Ok(())
    }

    fn preparar_usb3(&mut self, numero: u8) -> R<()> {
        let listo = |v: u32| v & portsc::HABILITADO != 0 && enlace_de(v) == portsc::ENLACE_U0;
        let limite = Instante::ahora().mas(Duracion::desde_ms(500));
        loop {
            let v = self.leer_puerto(numero);
            if v & portsc::CONECTADO == 0 {
                return Err(ErrorUsb::nuevo(format!("puerto {}", numero), Causa::Desconectado));
            }
            if listo(v) {
                self.borrar_cambios_puerto(numero);
                return Ok(());
            }
            let pls = enlace_de(v);
            if pls == portsc::ENLACE_INACTIVO || pls == portsc::ENLACE_CUMPLIMIENTO {
                break;
            }
            if limite.vencido() {
                break;
            }
            pausa_ms(10);
        }
        let v = self.borrar_cambios_puerto(numero);
        let pls = enlace_de(v);
        crate::nota!(
            "{}: puerto {} (USB 3) sin enlace tras esperar: PORTSC {:#010x}, enlace {}; reinicio en caliente",
            self.nombre,
            numero,
            v,
            nombre_enlace(pls)
        );
        self.escribir_puerto(numero, (v & portsc::NEUTRO) | portsc::REINICIO_CALIENTE);
        self.esperar_puerto(numero, 1500, "reinicio en caliente del puerto USB 3", |v| {
            v & (portsc::CAMBIO_REINICIO | portsc::CAMBIO_REINICIO_CALIENTE) != 0
        })?;
        self.borrar_cambios_puerto(numero);
        let v = self.leer_puerto(numero);
        if v & portsc::CONECTADO == 0 {
            return Err(ErrorUsb::nuevo(format!("puerto {}", numero), Causa::Desconectado));
        }
        if !listo(v) {
            // Algunos controladores piden un reinicio normal tras el en caliente.
            self.escribir_puerto(numero, (v & portsc::NEUTRO) | portsc::REINICIO);
            self.esperar_puerto(numero, 600, "reinicio del puerto USB 3", |v| v & portsc::CAMBIO_REINICIO != 0)?;
            self.borrar_cambios_puerto(numero);
        }
        pausa_ms(20);
        Ok(())
    }

    /// Espera a que el puerto cumpla `condicion`, hasta `ms` milisegundos.
    fn esperar_puerto(&self, numero: u8, ms: u64, que: &str, condicion: impl Fn(u32) -> bool) -> R<()> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
        loop {
            let v = self.leer_puerto(numero);
            if v == u32::MAX {
                return Err(ErrorUsb::nuevo(que, Causa::Muerto));
            }
            if condicion(v) {
                return Ok(());
            }
            if v & portsc::CONECTADO == 0 {
                return Err(ErrorUsb::nuevo(format!("puerto {}: {}", numero, que), Causa::Desconectado));
            }
            if limite.vencido() {
                return Err(ErrorUsb::plazo(format!(
                    "puerto {}: {} (PORTSC {:#010x}, enlace {})",
                    numero,
                    que,
                    v,
                    nombre_enlace(enlace_de(v))
                )));
            }
            pausa_ms(5);
        }
    }
}
