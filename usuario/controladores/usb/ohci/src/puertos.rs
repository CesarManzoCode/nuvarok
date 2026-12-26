//! Los puertos raíz (el concentrador raíz de 7.4).

use alloc::format;

use controlador::familias::usb::{
    Conexion, Enlace, EstadoPuerto, Velocidad, VelocidadEnlace, cambio,
};
use controlador::{Causa, Fallo, espera};

use crate::control::Ohci;
use crate::regs::{self, puerto};

const CAMBIOS: [(u32, u32); 5] = [
    (cambio::CONEXION, puerto::CAMBIO_CONEXION),
    (cambio::HABILITADO, puerto::CAMBIO_HABILITADO),
    (cambio::ENLACE, puerto::CAMBIO_SUSPENSION),
    (cambio::SOBRECORRIENTE, puerto::CAMBIO_SOBRECORRIENTE),
    (cambio::REINICIO, puerto::CAMBIO_REINICIO),
];

impl Ohci {
    fn registro(&self, n: u8) -> Result<usize, Fallo> {
        if n == 0 || n > self.puertos {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay un puerto {}", n)));
        }
        Ok(regs::PUERTO + 4 * (usize::from(n) - 1))
    }

    /// El estado de un puerto. El AMD-756 a veces devuelve basura: se vuelve a
    /// leer mientras haya bits reservados.
    pub fn leer_puerto(&self, n: u8) -> u32 {
        let Ok(r) = self.registro(n) else { return 0 };
        self.leer_raiz(r, 0xffe0_fce0)
    }

    fn ordenar(&self, n: u8, orden: u32) {
        if let Ok(r) = self.registro(n) {
            self.regs.escribir32(r, orden);
        }
    }

    pub fn cambios_de(v: u32) -> u32 {
        if v == u32::MAX {
            return 0;
        }
        CAMBIOS.iter().filter(|&&(_, r)| v & r != 0).fold(0, |c, &(b, _)| c | b)
    }

    pub fn estado(&mut self, n: u8) -> Result<EstadoPuerto, Fallo> {
        self.registro(n)?;
        let v = self.leer_puerto(n);
        if v == u32::MAX {
            return Err(Fallo::ausente("OHCI al leer un puerto"));
        }
        let conectado = v & puerto::CONECTADO != 0;
        let habilitado = v & puerto::HABILITADO != 0;
        let enlace = if !conectado {
            Enlace::Buscando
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
            energia: v & puerto::ENERGIA != 0 || self.siempre_con_corriente(),
            sobrecorriente: v & puerto::SOBRECORRIENTE != 0,
            enlace,
            cambios: Ohci::cambios_de(v),
            bruto: v,
        })
    }

    pub fn borrar(&mut self, n: u8, cambios: u32) -> Result<(), Fallo> {
        self.registro(n)?;
        let escribir = CAMBIOS.iter().filter(|&&(b, _)| cambios & b != 0).fold(0, |c, &(_, r)| c | r);
        self.ordenar(n, escribir);
        Ok(())
    }

    pub fn conectar(&mut self, n: u8, asentar: bool) -> Result<Conexion, Fallo> {
        self.registro(n)?;
        if asentar {
            espera::pausa_ms(100);
        }
        if self.leer_puerto(n) & puerto::CONECTADO == 0 {
            return Ok(Conexion::Vacio);
        }
        // El chip reinicia de a 10 ms; en un puerto raíz hacen falta 50.
        for _ in 0..5 {
            self.ordenar(n, puerto::CAMBIO_REINICIO);
            self.ordenar(n, puerto::ORDEN_REINICIAR);
            if !espera::hasta(50_000, || self.leer_puerto(n) & puerto::CAMBIO_REINICIO != 0) {
                return Err(Fallo::plazo(&format!(
                    "el fin del reinicio del puerto {} (estado {:#010x})",
                    n,
                    self.leer_puerto(n)
                )));
            }
            if self.leer_puerto(n) & puerto::CONECTADO == 0 {
                break;
            }
        }
        self.ordenar(n, puerto::CAMBIO_REINICIO);
        espera::pausa_ms(10);
        let v = self.leer_puerto(n);
        if v & puerto::CONECTADO == 0 {
            return Ok(Conexion::Vacio);
        }
        if v & puerto::HABILITADO == 0 {
            return Err(Fallo::protocolo(format!("el puerto {} no quedó habilitado tras el reinicio (estado {:#010x})", n, v)));
        }
        let velocidad = if v & puerto::BAJA != 0 { Velocidad::Baja } else { Velocidad::Completa };
        Ok(Conexion::Lista(VelocidadEnlace::de(velocidad)))
    }

    pub fn energia(&mut self, n: u8, encender: bool) -> Result<(), Fallo> {
        self.registro(n)?;
        if !self.corta_corriente(n) {
            return Err(Fallo::no_soportado("cortar la corriente de este puerto"));
        }
        self.ordenar(n, if encender { puerto::ORDEN_ENCENDER } else { puerto::ORDEN_APAGAR });
        espera::pausa_ms(if encender { self.asentamiento_ms } else { 1 });
        Ok(())
    }

    pub fn deshabilitar(&mut self, n: u8) -> Result<(), Fallo> {
        self.registro(n)?;
        self.ordenar(n, puerto::ORDEN_DESHABILITAR);
        Ok(())
    }

    pub fn dormir_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        self.registro(n)?;
        if self.sin_suspension {
            return Err(Fallo::no_soportado("suspender un puerto en este controlador"));
        }
        let v = self.leer_puerto(n);
        if v & puerto::HABILITADO == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el puerto {} no está habilitado ({:#010x})", n, v)));
        }
        self.ordenar(n, puerto::ORDEN_SUSPENDER);
        espera::pausa_ms(10);
        Ok(())
    }

    /// El chip mantiene la señal 20 ms y avisa con el cambio de suspensión.
    pub fn despertar_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        self.registro(n)?;
        if self.leer_puerto(n) & puerto::SUSPENDIDO == 0 {
            return Ok(());
        }
        self.ordenar(n, puerto::ORDEN_REANUDAR);
        if !espera::hasta(100_000, || self.leer_puerto(n) & puerto::SUSPENDIDO == 0) {
            return Err(Fallo::plazo(&format!("el fin de la reanudación del puerto {} ({:#010x})", n, self.leer_puerto(n))));
        }
        espera::pausa_ms(10);
        Ok(())
    }
}
