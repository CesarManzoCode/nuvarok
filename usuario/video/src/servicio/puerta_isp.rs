//! La puerta al procesador de imagen de cámara de una gráfica: un canal aparte
//! que solo habla `controlador::remoto::isp`, para el servicio `camara`. No es
//! una conexión de video.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use controlador::Fallo as FalloModulo;
use controlador::Causa;
use controlador::remoto::isp::{Servidor, rechazar};
use nv::interfaz::{modo_espera, senales};
use nv::{Canal, Error};

use super::Servicio;
use super::peticiones::Fallo;

pub struct PuertaCamara {
    pub clave: u64,
    canal: Canal,
    grafica: u32,
    servidor: Servidor,
}

impl Servicio {
    pub(super) fn da_puertas(&self, clave: u64) -> bool {
        self.conexiones.iter().any(|c| c.clave == clave && c.da_puertas)
    }

    /// Ofrece por `canal` el ISP de la primera gráfica en marcha que lo tenga;
    /// reemplaza a la puerta anterior.
    pub(super) fn abrir_puerta_isp(&mut self, canal: Canal) -> Result<(), Fallo> {
        let grafica = self
            .en_marcha()
            .into_iter()
            .find(|&id| self.controlador_de(id).is_ok_and(|c| c.con_puerta_isp(&mut |_| {})));
        let Some(grafica) = grafica else {
            return Err(Fallo::nuevo(
                Error::NoSoportado,
                String::from("ninguna gráfica en marcha ofrece un procesador de imagen de cámara"),
            ));
        };
        self.cerrar_puerta_isp();
        let clave = self.siguiente_clave;
        self.puerto
            .observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
            .map_err(|e| Fallo::nucleo("observar la puerta de la cámara", e))?;
        self.siguiente_clave += 1;
        self.puerta_isp = Some(PuertaCamara { clave, canal, grafica, servidor: Servidor::default() });
        Ok(())
    }

    pub(super) fn atender_puerta_isp(&mut self) {
        let Some(mut p) = self.puerta_isp.take() else { return };
        loop {
            let peticion = match p.canal.leer_peticion() {
                Ok(x) => x,
                Err(Error::DebeEsperar) => break,
                Err(Error::FormatoInvalido | Error::Interrumpido) => continue,
                Err(_) => {
                    self.puerta_isp = Some(p);
                    self.cerrar_puerta_isp();
                    return;
                }
            };
            let dormido = self.dormido;
            let mut respuesta = None;
            let mut datos = Some((peticion.datos, peticion.manijas));
            if !dormido && let Ok(c) = self.controlador_de(p.grafica) {
                c.con_puerta_isp(&mut |puerta| {
                    if let Some((d, m)) = datos.take() {
                        respuesta = Some(p.servidor.atender(puerta, &d, m));
                    }
                });
            }
            let respuesta = respuesta.unwrap_or_else(|| {
                let (causa, que) = if dormido {
                    (Causa::Suspendido, "el sistema se está durmiendo")
                } else {
                    (Causa::Ausente, "la gráfica de la cámara ya no está en marcha")
                };
                rechazar(&FalloModulo::nuevo(causa, que))
            });
            // Si ya cerró, la próxima lectura lo dice.
            let _ = p.canal.responder(peticion.id, &respuesta);
        }
        self.puerta_isp = Some(p);
    }

    /// Apaga lo que la cámara tenga encendido en el ISP y suelta su memoria.
    /// Con `dormir`, la gráfica olvida además lo que cargó.
    fn soltar_isp(&mut self, p: &mut PuertaCamara, dormir: bool) {
        let mut fallo = None;
        if let Ok(c) = self.controlador_de(p.grafica) {
            c.con_puerta_isp(&mut |puerta| {
                fallo = p.servidor.cerrar(puerta);
                if dormir {
                    puerta.olvidar();
                }
            });
        }
        if let Some(f) = fallo {
            self.anotar(format!("FALLO al apagar el ISP de la cámara: {}", f.texto));
        }
    }

    pub(super) fn cerrar_puerta_isp(&mut self) {
        let Some(mut p) = self.puerta_isp.take() else { return };
        let _ = self.puerto.cancelar_espera(p.clave);
        self.soltar_isp(&mut p, false);
    }

    /// Antes de dormir la gráfica. El canal se conserva.
    pub(super) fn dormir_puerta_isp(&mut self) {
        let Some(mut p) = self.puerta_isp.take() else { return };
        self.soltar_isp(&mut p, true);
        self.puerta_isp = Some(p);
    }
}
