//! Los puertos raíz. Sin interrupción de cambios: se miran cada tanto.

use alloc::format;

use controlador::familias::usb::{
    Conexion, Enlace, EstadoPuerto, Velocidad, VelocidadEnlace, cambio,
};
use controlador::{Causa, Fallo, espera};

use crate::control::Uhci;
use crate::regs::{self, puerto};

impl Uhci {
    fn registro(&self, n: u8) -> Result<u16, Fallo> {
        if n == 0 || n > self.puertos {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay un puerto {}", n)));
        }
        Ok(regs::PORTSC + 2 * u16::from(n - 1))
    }

    pub fn portsc(&self, n: u8) -> u16 {
        self.registro(n).map_or(0, |r| self.io.leer16(r))
    }

    /// Cambia unos bits sin borrar de paso ningún cambio.
    fn cambiar_puerto(&self, n: u8, quitar: u16, poner: u16) {
        if let Ok(r) = self.registro(n) {
            self.io.escribir16(r, self.io.leer16(r) & !(puerto::RWC | quitar) | poner);
        }
    }

    fn sobrecorriente(&self, v: u16) -> bool {
        (v & puerto::SOBRECORRIENTE != 0) != self.sobrecorriente_invertida
    }

    pub fn cambios_de(&self, n: u8, v: u16) -> u32 {
        if v == u16::MAX {
            return 0;
        }
        let mut c = self.cambios_propios.get(usize::from(n) - 1).copied().unwrap_or(0);
        if v & puerto::CAMBIO_CONEXION != 0 {
            c |= cambio::CONEXION;
        }
        if v & puerto::CAMBIO_HABILITADO != 0 {
            c |= cambio::HABILITADO;
        }
        if v & puerto::CAMBIO_SOBRECORRIENTE != 0 {
            c |= cambio::SOBRECORRIENTE;
        }
        // El aparato pidió que lo reanuden.
        if v & puerto::SUSPENDIDO != 0 && v & puerto::REANUDACION != 0 {
            c |= cambio::ENLACE;
        }
        c
    }

    pub fn estado(&mut self, n: u8) -> Result<EstadoPuerto, Fallo> {
        let r = self.registro(n)?;
        let v = self.io.leer16(r);
        if v == u16::MAX {
            return Err(Fallo::ausente("UHCI al leer un puerto"));
        }
        let conectado = v & puerto::CONECTADO != 0;
        let habilitado = v & puerto::HABILITADO != 0;
        let enlace = if !conectado {
            Enlace::Buscando
        } else if v & puerto::REANUDACION != 0 {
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
            energia: true,
            sobrecorriente: self.sobrecorriente(v),
            enlace,
            cambios: self.cambios_de(n, v),
            bruto: u32::from(v),
        })
    }

    pub fn borrar(&mut self, n: u8, cambios: u32) -> Result<(), Fallo> {
        let r = self.registro(n)?;
        let mut escribir = self.io.leer16(r) & !puerto::RWC;
        for (bit, registro) in [
            (cambio::CONEXION, puerto::CAMBIO_CONEXION),
            (cambio::HABILITADO, puerto::CAMBIO_HABILITADO),
            (cambio::SOBRECORRIENTE, puerto::CAMBIO_SOBRECORRIENTE),
        ] {
            if cambios & bit != 0 {
                escribir |= registro;
            }
        }
        self.io.escribir16(r, escribir);
        if let Some(c) = self.cambios_propios.get_mut(usize::from(n) - 1) {
            *c &= !cambios;
        }
        Ok(())
    }

    pub fn conectar(&mut self, n: u8, asentar: bool) -> Result<Conexion, Fallo> {
        let r = self.registro(n)?;
        if asentar {
            espera::pausa_ms(100);
        }
        if self.io.leer16(r) & puerto::CONECTADO == 0 {
            return Ok(Conexion::Vacio);
        }
        self.cambiar_puerto(n, puerto::SUSPENDIDO | puerto::REANUDACION, puerto::REINICIO);
        espera::pausa_ms(50);
        self.cambiar_puerto(n, puerto::REINICIO, 0);
        espera::pausa_us(10);
        if self.reinicio_lento {
            // El de HP tarda hasta 250 µs en avisar el fin.
            espera::hasta(250, || self.io.leer16(r) & puerto::CAMBIO_CONEXION != 0);
        }
        // El controlador no habilita solo, y a veces no a la primera.
        let mut v = 0;
        for _ in 0..10 {
            self.io.escribir16(r, self.io.leer16(r) | puerto::RWC | puerto::HABILITADO);
            espera::pausa_us(200);
            v = self.io.leer16(r);
            if v & puerto::CONECTADO == 0 || v & puerto::HABILITADO != 0 && v & puerto::CAMBIO_HABILITADO == 0 {
                break;
            }
        }
        if v & puerto::CONECTADO == 0 {
            return Ok(Conexion::Vacio);
        }
        if v & puerto::HABILITADO == 0 {
            return Err(Fallo::protocolo(format!("el puerto {} no quedó habilitado tras el reinicio (PORTSC {:#06x})", n, v)));
        }
        // Recuperación tras el reinicio.
        espera::pausa_ms(10);
        let velocidad = if v & puerto::BAJA != 0 { Velocidad::Baja } else { Velocidad::Completa };
        Ok(Conexion::Lista(VelocidadEnlace::de(velocidad)))
    }

    pub fn deshabilitar(&mut self, n: u8) -> Result<(), Fallo> {
        self.registro(n)?;
        self.cambiar_puerto(n, puerto::HABILITADO, 0);
        Ok(())
    }

    pub fn dormir_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        self.registro(n)?;
        let v = self.portsc(n);
        if v & puerto::HABILITADO == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el puerto {} no está habilitado ({:#06x})", n, v)));
        }
        self.cambiar_puerto(n, 0, puerto::SUSPENDIDO);
        espera::pausa_ms(10);
        Ok(())
    }

    pub fn despertar_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        let r = self.registro(n)?;
        if self.io.leer16(r) & puerto::SUSPENDIDO == 0 {
            return Ok(());
        }
        self.cambiar_puerto(n, 0, puerto::REANUDACION);
        espera::pausa_ms(20);
        self.cambiar_puerto(n, puerto::REANUDACION | puerto::SUSPENDIDO, 0);
        if !espera::hasta(10_000, || self.io.leer16(r) & (puerto::REANUDACION | puerto::SUSPENDIDO) == 0) {
            return Err(Fallo::plazo(&format!("el fin de la reanudación del puerto {} ({:#06x})", n, self.io.leer16(r))));
        }
        espera::pausa_ms(10);
        if let Some(c) = self.cambios_propios.get_mut(usize::from(n) - 1) {
            *c |= cambio::ENLACE;
        }
        Ok(())
    }
}
