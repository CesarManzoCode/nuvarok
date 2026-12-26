//! Los puertos raíz (4.2 y 4.3), con la entrega de los aparatos lentos a los
//! compañeros.

use alloc::format;

use controlador::familias::usb::{
    Conexion, Enlace, EstadoPuerto, Prueba, Velocidad, VelocidadEnlace, cambio,
};
use controlador::{Causa, Fallo, espera};

use crate::control::Ehci;
use crate::regs::{self, cmd, puerto, sts};

impl Ehci {
    fn registro(&self, n: u8) -> Result<usize, Fallo> {
        if n == 0 || n > self.puertos {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay un puerto {}", n)));
        }
        Ok(regs::PORTSC + 4 * (usize::from(n) - 1))
    }

    pub fn portsc(&self, n: u8) -> u32 {
        self.registro(n).map_or(0, |r| self.leer_op(r))
    }

    /// Cambia unos bits sin borrar de paso ningún cambio.
    pub fn cambiar_puerto(&self, n: u8, quitar: u32, poner: u32) {
        if let Ok(r) = self.registro(n) {
            self.escribir_op(r, self.leer_op(r) & !(puerto::RWC | quitar) | poner);
        }
    }

    pub fn cambios_de(&self, n: u8, v: u32) -> u32 {
        if v == u32::MAX {
            return 0;
        }
        let mut c = self.cambios_propios.get(usize::from(n) - 1).copied().unwrap_or(0);
        if v & puerto::CAMBIO_CONEXION != 0 {
            c |= cambio::CONEXION;
        }
        if v & puerto::CAMBIO_HABILITADO != 0 {
            c |= cambio::HABILITADO;
        }
        if v & puerto::CAMBIO_SOBRECORRIENTE != 0
            && (!self.ignorar_sobrecorriente || v & puerto::SOBRECORRIENTE != 0)
        {
            c |= cambio::SOBRECORRIENTE;
        }
        // El aparato pidió que lo reanuden.
        if v & puerto::SUSPENDIDO != 0 && v & puerto::REANUDAR != 0 {
            c |= cambio::ENLACE;
        }
        c
    }

    pub fn estado(&mut self, n: u8) -> Result<EstadoPuerto, Fallo> {
        let r = self.registro(n)?;
        let v = self.leer_op(r);
        if v == u32::MAX {
            return Err(Fallo::ausente("EHCI al leer un puerto"));
        }
        let ajeno = v & puerto::COMPANERO != 0;
        let conectado = !ajeno && v & puerto::CONECTADO != 0;
        let habilitado = !ajeno && v & puerto::HABILITADO != 0;
        let enlace = if !conectado {
            Enlace::Buscando
        } else if v & puerto::REANUDAR != 0 {
            Enlace::Reanudando
        } else if v & puerto::SUSPENDIDO != 0 {
            Enlace::U3
        } else if habilitado {
            Enlace::U0
        } else {
            Enlace::Deshabilitado
        };
        Ok(EstadoPuerto {
            conectado,
            habilitado,
            energia: !self.con_corriente() || v & puerto::ENERGIA != 0,
            sobrecorriente: v & puerto::SOBRECORRIENTE != 0,
            enlace,
            cambios: self.cambios_de(n, v),
            bruto: v,
        })
    }

    pub fn borrar(&mut self, n: u8, cambios: u32) -> Result<(), Fallo> {
        let r = self.registro(n)?;
        let mut escribir = self.leer_op(r) & !puerto::RWC;
        for (bit, registro) in [
            (cambio::CONEXION, puerto::CAMBIO_CONEXION),
            (cambio::HABILITADO, puerto::CAMBIO_HABILITADO),
            (cambio::SOBRECORRIENTE, puerto::CAMBIO_SOBRECORRIENTE),
        ] {
            if cambios & bit != 0 {
                escribir |= registro;
            }
        }
        self.escribir_op(r, escribir);
        if let Some(c) = self.cambios_propios.get_mut(usize::from(n) - 1) {
            *c &= !cambios;
        }
        Ok(())
    }

    /// Entrega el puerto a su OHCI o UHCI.
    fn ceder(&mut self, n: u8, por_que: &str) -> Result<Conexion, Fallo> {
        if !self.companeros {
            return Err(Fallo::no_soportado(&format!(
                "el aparato de {} en el puerto {} de un EHCI sin compañeros ni traductor",
                por_que, n
            )));
        }
        self.cambiar_puerto(n, 0, puerto::COMPANERO);
        self.diario.anotar(format!("puerto {}: aparato de {}, al compañero", n, por_que));
        Ok(Conexion::Cedida)
    }

    pub fn conectar(&mut self, n: u8, asentar: bool) -> Result<Conexion, Fallo> {
        let r = self.registro(n)?;
        if asentar {
            espera::pausa_ms(100);
        }
        let v = self.leer_op(r);
        if v == u32::MAX {
            return Err(Fallo::ausente("EHCI al conectar un puerto"));
        }
        if v & puerto::COMPANERO != 0 {
            return Ok(Conexion::Cedida);
        }
        if v & puerto::CONECTADO == 0 {
            return Ok(Conexion::Vacio);
        }
        if v & puerto::LINEAS == puerto::LINEAS_K && !self.tt_integrado {
            return self.ceder(n, "baja velocidad");
        }
        self.cambiar_puerto(n, puerto::HABILITADO, puerto::REINICIO);
        espera::pausa_ms(50);
        self.cambiar_puerto(n, puerto::REINICIO, 0);
        if !espera::hasta(20_000, || self.leer_op(r) & puerto::REINICIO == 0) {
            return Err(Fallo::plazo(&format!("el fin del reinicio del puerto {} (PORTSC {:#010x})", n, self.leer_op(r))));
        }
        // Recuperación tras el reinicio.
        espera::pausa_ms(10);
        let v = self.leer_op(r);
        if v & puerto::CONECTADO == 0 {
            return Ok(Conexion::Vacio);
        }
        if v & puerto::HABILITADO == 0 {
            return self.ceder(n, "plena velocidad");
        }
        let velocidad = match (self.tt_integrado, (v >> 26) & 3) {
            (true, 0) => Velocidad::Completa,
            (true, 1) => Velocidad::Baja,
            _ => Velocidad::Alta,
        };
        Ok(Conexion::Lista(VelocidadEnlace::de(velocidad)))
    }

    pub fn energia(&mut self, n: u8, encender: bool) -> Result<(), Fallo> {
        self.registro(n)?;
        if !self.con_corriente() {
            return Err(Fallo::no_soportado("cortar la corriente de los puertos de este EHCI"));
        }
        let (quitar, poner) = if encender { (0, puerto::ENERGIA) } else { (puerto::ENERGIA, 0) };
        self.cambiar_puerto(n, quitar, poner);
        espera::pausa_ms(if encender { 20 } else { 1 });
        Ok(())
    }

    pub fn deshabilitar(&mut self, n: u8) -> Result<(), Fallo> {
        self.registro(n)?;
        self.cambiar_puerto(n, puerto::HABILITADO, 0);
        Ok(())
    }

    pub fn dormir_puerto(&mut self, n: u8, despertar: bool) -> Result<(), Fallo> {
        let r = self.registro(n)?;
        if self.sin_suspension {
            return Err(Fallo::no_soportado("suspender un puerto en este NForce2"));
        }
        let v = self.leer_op(r);
        if v & puerto::HABILITADO == 0 || v & puerto::COMPANERO != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el puerto {} no está habilitado (PORTSC {:#010x})", n, v)));
        }
        let avisos = if despertar { puerto::DESPERTAR } else { 0 };
        self.cambiar_puerto(n, puerto::DESPERTAR, puerto::SUSPENDIDO | avisos);
        espera::pausa_ms(10);
        Ok(())
    }

    pub fn despertar_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        let r = self.registro(n)?;
        let v = self.leer_op(r);
        if v & puerto::SUSPENDIDO == 0 {
            return Ok(());
        }
        // Si lo pidió el aparato, el bit ya está puesto.
        if v & puerto::REANUDAR == 0 {
            self.cambiar_puerto(n, 0, puerto::REANUDAR);
        }
        espera::pausa_ms(20);
        self.cambiar_puerto(n, puerto::REANUDAR, 0);
        if !espera::hasta(10_000, || self.leer_op(r) & puerto::REANUDAR == 0) {
            return Err(Fallo::plazo(&format!("el fin de la reanudación del puerto {} (PORTSC {:#010x})", n, self.leer_op(r))));
        }
        espera::pausa_ms(10);
        if let Some(c) = self.cambios_propios.get_mut(usize::from(n) - 1) {
            *c |= cambio::ENLACE;
        }
        Ok(())
    }

    /// Modos de prueba (4.14). Se sale reiniciando el controlador.
    pub fn probar(&mut self, n: u8, prueba: Prueba) -> Result<(), Fallo> {
        let r = self.registro(n)?;
        let modo: u32 = match prueba {
            Prueba::J => 1,
            Prueba::K => 2,
            Prueba::Se0Nak => 3,
            Prueba::Paquete => 4,
            Prueba::ForzarHabilitado => 5,
        };
        if self.leer_op(r) & puerto::COMPANERO != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "el puerto es del compañero"));
        }
        for p in 1..=self.puertos {
            if self.portsc(p) & (puerto::HABILITADO | puerto::COMPANERO) == puerto::HABILITADO {
                self.cambiar_puerto(p, 0, puerto::SUSPENDIDO);
            }
        }
        self.detener_chip();
        if !espera::hasta(20_000, || self.leer_op(regs::USBSTS) & sts::DETENIDO != 0) {
            return Err(Fallo::plazo("que el controlador se detenga para la prueba"));
        }
        self.cambiar_puerto(n, 0xf << puerto::PRUEBA_DESDE, modo << puerto::PRUEBA_DESDE);
        if prueba == Prueba::ForzarHabilitado {
            let orden = self.leer_op(regs::USBCMD);
            self.escribir_op(regs::USBCMD, orden | cmd::CORRER);
        }
        Ok(())
    }
}
