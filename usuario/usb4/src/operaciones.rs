//! Las operaciones que un enrutador USB4 hace por encargo: se deja el pedido en
//! sus registros, se espera y se recoge la respuesta. Con administrador de
//! firmware el pedido pasa por él, que es quien usa esos registros.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::dominio::Dominio;
use crate::registros::{enr, tipo};
use crate::topologia::{Ad, Creditos};

pub mod codigo {
    pub const DP_CONSULTAR: u16 = 0x10;
    pub const DP_TOMAR: u16 = 0x11;
    pub const DP_SOLTAR: u16 = 0x12;
    pub const NVM_LEER: u16 = 0x22;
    pub const DROM_LEER: u16 = 0x24;
    pub const BUFERES: u16 = 0x33;
}

/// Palabras de datos de una operación.
pub const DATOS: usize = 16;

/// Lo que devolvió una operación.
#[derive(Clone, Debug, Default)]
pub struct Resultado {
    pub estado: u8,
    pub metadato: u32,
    pub datos: Vec<u32>,
}

impl Dominio {
    /// Hace una operación. Una que el enrutador no conoce da `NoSoportado`; una
    /// que hizo y salió mal vuelve con su `estado`.
    pub(crate) fn operacion(&mut self, e: u32, codigo: u16, metadato: Option<u32>, recibir: usize) -> Result<Resultado, Fallo> {
        if recibir > DATOS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una operación no devuelve {} palabras", recibir)));
        }
        if self.firmware.is_some() {
            match self.icm_operacion(e, codigo, metadato, recibir) {
                Err(f) if f.causa == Causa::NoSoportado => {}
                r => return r,
            }
        }
        if let Some(m) = metadato {
            self.escribir_enr(e, enr::OPERACION_METADATO, &[m])?;
        }
        self.escribir_enr(e, enr::OPERACION, &[u32::from(codigo) | enr::OPERACION_VALIDA])?;
        let que = format!("la operación {:#x} del enrutador", codigo);
        let v = self.esperar_enr(e, &que, enr::OPERACION, enr::OPERACION_VALIDA, 0, 500)?;
        if v & enr::OPERACION_SIN_SOPORTE != 0 {
            return Err(Fallo::no_soportado(&que));
        }
        let mut r = Resultado { estado: (v >> 24 & 0x3F) as u8, metadato: 0, datos: alloc::vec![0; recibir] };
        if metadato.is_some() {
            r.metadato = self.enr1(e, enr::OPERACION_METADATO)?;
        }
        if recibir != 0 {
            self.leer_enr(e, enr::OPERACION_DATOS, &mut r.datos)?;
        }
        Ok(r)
    }

    /// Lee `largo` bytes por bloques de una memoria del enrutador, con tres
    /// intentos por bloque.
    pub(crate) fn leer_memoria(
        &mut self,
        desde: u32,
        largo: usize,
        mut bloque: impl FnMut(&mut Dominio, u32, usize) -> Result<Vec<u32>, Fallo>,
    ) -> Result<Vec<u8>, Fallo> {
        let salto = desde as usize % 4;
        let mut palabra = desde / 4;
        let mut quedan = (salto + largo).div_ceil(4);
        let mut bytes: Vec<u8> = Vec::with_capacity(quedan * 4);
        while quedan != 0 {
            let n = quedan.min(DATOS);
            let mut intentos = 3;
            let leido = loop {
                match bloque(self, palabra, n) {
                    Ok(v) if v.len() >= n => break v,
                    Ok(v) => return Err(Fallo::protocolo(format!("un bloque trajo {} palabras de {}", v.len(), n))),
                    Err(f) => {
                        intentos -= 1;
                        if intentos == 0 || f.causa == Causa::Ausente {
                            return Err(f);
                        }
                    }
                }
            };
            for v in leido.iter().take(n) {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            palabra += n as u32;
            quedan -= n;
        }
        bytes.drain(..salto);
        bytes.truncate(largo);
        Ok(bytes)
    }

    pub(crate) fn drom_usb4(&mut self, e: u32, desde: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
        self.leer_memoria(desde, largo, |d, palabra, n| {
            let r = d.operacion(e, codigo::DROM_LEER, Some((n as u32 & 0x1F) << 15 | (palabra << 2 & 0x7FFC)), n)?;
            comprobar("leer la DROM", r)
        })
    }

    pub(crate) fn nvm_usb4(&mut self, e: u32, desde: u32, largo: usize) -> Result<Vec<u8>, Fallo> {
        self.leer_memoria(desde, largo, |d, palabra, n| {
            let r = d.operacion(e, codigo::NVM_LEER, Some((n as u32 & 0xF) << 24 | (palabra << 2 & 0x00FF_FFFC)), n)?;
            comprobar("leer la NVM", r)
        })
    }

    /// Pregunta cuántos búferes quiere el enrutador para cada protocolo. Lo que
    /// no dice completo no se usa: se queda con el reparto de siempre.
    pub(crate) fn pedir_creditos(&mut self, e: u32) -> Result<(), Fallo> {
        let r = self.operacion(e, codigo::BUFERES, Some(0), DATOS)?;
        if r.estado != 0 {
            return Err(Fallo::protocolo(format!("el reparto de búferes dio el estado {}", r.estado)));
        }
        let cuantos = (r.metadato & 0xFF) as usize;
        if cuantos > DATOS {
            return Err(Fallo::protocolo(format!("el reparto de búferes trae {} entradas", cuantos)));
        }
        let mut valores = [None::<u16>; 6];
        for v in r.datos.iter().take(cuantos) {
            if let Some(lugar) = valores.get_mut((v & 0xFFFF) as usize) {
                *lugar = Some((v >> 16) as u16);
            }
        }
        let [_, usb3, dp_aux, dp_video, pcie, equipos] = valores;
        let raiz = self.topo.ruta(e) == 0;
        if raiz && equipos.is_none() {
            return Err(Fallo::protocolo("el enrutador del equipo no dice cuántos búferes quiere entre equipos"));
        }
        let x = self.topo.enr_mut(e)?;
        x.creditos = Creditos {
            repartidos: true,
            usb3: usb3.unwrap_or(0),
            dp_aux: dp_aux.unwrap_or(0),
            dp_video: dp_video.unwrap_or(0),
            pcie: pcie.unwrap_or(0),
            equipos: equipos.unwrap_or(0),
        };
        Ok(())
    }

    /// Con los adaptadores ya leídos: si falta el dato de un protocolo que el
    /// enrutador tiene, no se usa su reparto.
    pub(crate) fn revisar_creditos(&mut self, e: u32) {
        let Ok(x) = self.topo.enr(e) else { return };
        let c = x.creditos;
        if !c.repartidos {
            return;
        }
        let hay = |t: u32| x.primero(t).is_some();
        let carriles = x.adaptadores.iter().filter(|a| a.es_carril()).count();
        let falta = if (hay(tipo::DP_ENTRADA) || hay(tipo::DP_SALIDA) || carriles > 2) && c.dp_aux == 0 {
            "DisplayPort AUX"
        } else if (hay(tipo::DP_SALIDA) || carriles > 2) && c.dp_video == 0 {
            "DisplayPort"
        } else if (hay(tipo::USB3_ABAJO) || hay(tipo::USB3_ARRIBA)) && c.usb3 == 0 {
            "USB 3"
        } else if (hay(tipo::PCIE_ABAJO) || hay(tipo::PCIE_ARRIBA)) && c.pcie == 0 {
            "PCIe"
        } else {
            return;
        };
        self.anotar(format!("el enrutador {} no dice cuántos búferes quiere para {}: se usa el reparto común", e, falta));
        if let Ok(x) = self.topo.enr_mut(e) {
            x.creditos = Creditos::default();
        }
    }

    // --- Recursos DisplayPort ---

    /// `true` si la entrada DP está libre para un túnel.
    pub(crate) fn dp_disponible(&mut self, entrada: Ad) -> bool {
        if !self.topo.ver(entrada.e).is_some_and(|x| x.es_usb4()) {
            return self.lc_sumidero_libre(entrada).unwrap_or(false);
        }
        match self.operacion(entrada.e, codigo::DP_CONSULTAR, Some(u32::from(entrada.p)), 0) {
            Ok(r) => r.estado == 0,
            // Sin la operación, siempre está.
            Err(f) => f.causa == Causa::NoSoportado,
        }
    }

    pub(crate) fn dp_tomar(&mut self, entrada: Ad) -> Result<(), Fallo> {
        if !self.topo.enr(entrada.e)?.es_usb4() {
            return self.lc_sumidero_tomar(entrada, true);
        }
        match self.operacion(entrada.e, codigo::DP_TOMAR, Some(u32::from(entrada.p)), 0) {
            Ok(r) if r.estado != 0 => {
                Err(Fallo::nuevo(Causa::Lleno, format!("la entrada DP {} está ocupada (estado {})", entrada.p, r.estado)))
            }
            Ok(_) => Ok(()),
            Err(f) if f.causa == Causa::NoSoportado => Ok(()),
            Err(f) => Err(f),
        }
    }

    pub(crate) fn dp_soltar(&mut self, entrada: Ad) -> Result<(), Fallo> {
        if !self.topo.enr(entrada.e)?.es_usb4() {
            return self.lc_sumidero_tomar(entrada, false);
        }
        match self.operacion(entrada.e, codigo::DP_SOLTAR, Some(u32::from(entrada.p)), 0) {
            Ok(r) if r.estado != 0 => Err(Fallo::protocolo(format!("soltar la entrada DP {} dio el estado {}", entrada.p, r.estado))),
            Ok(_) => Ok(()),
            Err(f) if f.causa == Causa::NoSoportado => Ok(()),
            Err(f) => Err(f),
        }
    }
}

fn comprobar(que: &str, r: Resultado) -> Result<Vec<u32>, Fallo> {
    if r.estado == 0 { Ok(r.datos) } else { Err(Fallo::protocolo(format!("{}: el enrutador dio el estado {}", que, r.estado))) }
}
