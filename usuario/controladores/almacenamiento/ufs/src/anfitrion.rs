//! El anfitrión UFS: habilitarlo, levantar el enlace, hablar con UniPro y
//! elegir el engranaje y el ahorro.

use alloc::format;
use alloc::string::String;

use controlador::espera;
use controlador::pci::Registros;
use controlador::{Causa, Fallo};

use crate::reg::{self, dme, is, pa};

const PLAZO_UIC_US: u64 = 1_000_000;

pub struct Anfitrion {
    pub r: Registros,
    pub version: u32,
    pub cap: u32,
    /// Los Intel EHL, LKF y ADL fallan con el hibern8 automático.
    pub sin_ahit: bool,
    /// Hay que apagar la señal LCC antes del enlace (Intel y Qualcomm).
    pub sin_lcc: bool,
    pub qcom: Option<Qcom>,
}

/// Un anfitrión de Qualcomm. Los relojes y el PHY los deja andando el firmware; al
/// reiniciarse, el anfitrión olvida lo que se guarda aquí.
#[derive(Clone, Copy, Debug)]
pub struct Qcom {
    pub mayor: u32,
    pub menor: u32,
    ciclos_us: u32,
    arranque: Option<u32>,
}

impl Qcom {
    pub fn leer(r: &Registros) -> Result<Qcom, Fallo> {
        if r.largo() < 0x100 {
            return Err(Fallo::protocolo(format!("UFS: solo {:#x} bytes de registros", r.largo())));
        }
        let v = r.leer32(reg::qcom::VERSION);
        let (mayor, menor) = (v >> 28, v >> 16 & 0xfff);
        let guarda = (mayor, menor) >= (6, 2) && r.largo() >= reg::qcom::ARRANQUE + 4;
        Ok(Qcom {
            mayor,
            menor,
            ciclos_us: r.leer32(reg::qcom::CICLOS_US),
            arranque: guarda.then(|| r.leer32(reg::qcom::ARRANQUE)),
        })
    }
}

/// El engranaje y los carriles en uso.
#[derive(Clone, Copy, Debug, Default)]
pub struct Modo {
    pub engranaje_rx: u32,
    pub engranaje_tx: u32,
    pub carriles_rx: u32,
    pub carriles_tx: u32,
    pub alta: bool,
}

impl Modo {
    /// Mbit/s aproximados de recepción: los engranajes de alta velocidad doblan
    /// desde 1248, con 8b10b hasta el 3 y 128b132b desde el 5.
    pub fn velocidad(&self) -> u32 {
        if !self.alta {
            return 0;
        }
        let por_carril = match self.engranaje_rx {
            1 => 1166,
            2 => 2332,
            3 => 4664,
            4 => 9328,
            5 => 18_656,
            _ => 0,
        };
        por_carril * self.carriles_rx
    }

    pub fn texto(&self) -> String {
        format!(
            "{}-G{} x{} (envío G{} x{})",
            if self.alta { "HS" } else { "PWM" },
            self.engranaje_rx,
            self.carriles_rx,
            self.engranaje_tx,
            self.carriles_tx
        )
    }
}

impl Anfitrion {
    pub fn nuevo(r: Registros, sin_ahit: bool, sin_lcc: bool, qcom: Option<Qcom>) -> Anfitrion {
        // La versión 2 de Qualcomm anuncia mal la suya.
        let version = if qcom.is_some_and(|q| q.mayor == 2) { 0x200 } else { r.leer32(reg::VER) };
        let cap = r.leer32(reg::CAP);
        Anfitrion { r, version, cap, sin_ahit, sin_lcc, qcom }
    }

    pub fn ausente(&self) -> bool {
        self.r.leer32(reg::VER) == u32::MAX
    }

    /// Todo lo que el anfitrión dice de un error, y lo borra.
    pub fn errores(&self) -> String {
        format!(
            "IS {:#x}, HCS {:#x}, PA {:#x}, DL {:#x}, N {:#x}, T {:#x}, DME {:#x}",
            self.r.leer32(reg::IS),
            self.r.leer32(reg::HCS),
            self.r.leer32(reg::UECPA),
            self.r.leer32(reg::UECDL),
            self.r.leer32(reg::UECN),
            self.r.leer32(reg::UECT),
            self.r.leer32(reg::UECDME)
        )
    }

    /// Apaga el anfitrión: deja de tocar la memoria.
    pub fn detener(&self) {
        self.r.escribir32(reg::HCE, 0);
        let _ = espera::hasta(100_000, || self.r.leer32(reg::HCE) & 1 == 0);
    }

    /// Apaga y enciende el anfitrión (HCE).
    pub fn habilitar(&self) -> Result<(), Fallo> {
        let r = &self.r;
        for intento in 0..3 {
            if r.leer32(reg::HCE) & 1 != 0 {
                r.escribir32(reg::HCE, 0);
                if !espera::hasta(100_000, || r.leer32(reg::HCE) & 1 == 0) {
                    return Err(Fallo::plazo("UFS: el anfitrión no se apaga"));
                }
            }
            if let Some(q) = &self.qcom {
                r.cambiar32(reg::qcom::CFG1, 0, reg::qcom::UNIPRO);
                if q.mayor >= 5 {
                    r.cambiar32(reg::qcom::CFG0, reg::qcom::UNIPRO_G4, 0);
                }
            }
            r.escribir32(reg::HCE, 1);
            espera::pausa_ms(1);
            if espera::hasta(50_000 << intento, || r.leer32(reg::HCE) & 1 != 0) {
                // Los avisos quedan encendidos para que IS los registre; la
                // interrupción PCI está apagada y todo se sondea.
                r.escribir32(reg::IE, is::UIC_FIN | is::MODO_ENERGIA | is::HIBERN8_ENTRO | is::HIBERN8_SALIO);
                return Ok(());
            }
        }
        Err(Fallo::plazo("UFS: el anfitrión no se enciende"))
    }

    /// Una orden UIC. Devuelve el código de resultado y el tercer argumento.
    fn uic(&self, orden: u32, a1: u32, a2: u32, a3: u32) -> Result<(u8, u32), Fallo> {
        let r = &self.r;
        if !espera::hasta(PLAZO_UIC_US, || r.leer32(reg::HCS) & reg::hcs::UIC_LISTO != 0) {
            return Err(Fallo::plazo(&format!("UFS: no se puede dar la orden UIC {:#x}: {}", orden, self.errores())));
        }
        r.escribir32(reg::IS, is::UIC_FIN);
        r.escribir32(reg::UCMDARG1, a1);
        r.escribir32(reg::UCMDARG2, a2);
        r.escribir32(reg::UCMDARG3, a3);
        r.escribir32(reg::UICCMD, orden);
        if !espera::hasta(PLAZO_UIC_US, || r.leer32(reg::IS) & is::UIC_FIN != 0) {
            return Err(Fallo::plazo(&format!("UFS: la orden UIC {:#x} no termina: {}", orden, self.errores())));
        }
        r.escribir32(reg::IS, is::UIC_FIN);
        Ok((r.leer32(reg::UCMDARG2) as u8, r.leer32(reg::UCMDARG3)))
    }

    fn uic_bien(&self, orden: u32, atributo: u32, valor: u32) -> Result<u32, Fallo> {
        let (codigo, v) = self.uic(orden, atributo << 16, 0, valor)?;
        if codigo != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("UFS: orden UIC {:#x} sobre {:#06x}: código {:#x}", orden, atributo, codigo)));
        }
        Ok(v)
    }

    pub fn leer(&self, atributo: u32) -> Result<u32, Fallo> {
        self.uic_bien(dme::GET, atributo, 0)
    }

    pub fn leer_del_aparato(&self, atributo: u32) -> Result<u32, Fallo> {
        self.uic_bien(dme::PEER_GET, atributo, 0)
    }

    pub fn fijar(&self, atributo: u32, valor: u32) -> Result<(), Fallo> {
        self.uic_bien(dme::SET, atributo, valor).map(|_| ())
    }

    /// DME_LINKSTARTUP hasta que el aparato esté presente.
    pub fn enlazar(&self) -> Result<(), Fallo> {
        let mut ultimo = 0;
        for intento in 0..4 {
            if let Some(q) = &self.qcom {
                if q.ciclos_us != 0 {
                    self.r.escribir32(reg::qcom::CICLOS_US, q.ciclos_us);
                }
                if let Some(v) = q.arranque {
                    self.r.escribir32(reg::qcom::ARRANQUE, v);
                }
            }
            if self.sin_lcc && self.leer(pa::LCC).is_ok_and(|v| v != 0) {
                self.fijar(pa::LCC, 0)?;
            }
            let (codigo, _) = self.uic(dme::LINK_STARTUP, 0, 0, 0)?;
            ultimo = codigo;
            if codigo == 0 && self.r.leer32(reg::HCS) & reg::hcs::APARATO != 0 {
                // Errores que deja el arranque del enlace.
                let _ = self.r.leer32(reg::UECPA);
                return Ok(());
            }
            if intento < 3 {
                self.habilitar()?;
            }
        }
        Err(Fallo::protocolo(format!("UFS: el enlace no arranca (código {:#x}): {}", ultimo, self.errores())))
    }

    /// Espera el fin de un cambio de energía y mira cómo quedó.
    fn fin_energia(&self, orden: u32, bit: u32, a1: u32, a3: u32) -> Result<(), Fallo> {
        self.r.escribir32(reg::IS, bit);
        let (codigo, _) = self.uic(orden, a1, 0, a3)?;
        if codigo != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("UFS: cambio de energía rechazado, código {:#x}", codigo)));
        }
        if !espera::hasta(PLAZO_UIC_US, || self.r.leer32(reg::IS) & bit != 0) {
            return Err(Fallo::plazo(&format!("UFS: el cambio de energía no termina: {}", self.errores())));
        }
        self.r.escribir32(reg::IS, bit);
        // Bits 10:8 de HCS: 1 es el cambio hecho.
        let estado = self.r.leer32(reg::HCS) >> 8 & 7;
        if estado != 1 {
            return Err(Fallo::protocolo(format!("UFS: el cambio de energía acabó en {}: {}", estado, self.errores())));
        }
        Ok(())
    }

    pub fn hibernar(&self, si: bool) -> Result<(), Fallo> {
        if si {
            self.fin_energia(dme::HIBER_ENTER, is::HIBERN8_ENTRO, 0, 0)
        } else {
            self.fin_energia(dme::HIBER_EXIT, is::HIBERN8_SALIO, 0, 0)
        }
    }

    /// El tiempo ocioso tras el que el enlace entra solo en hibern8; 0 lo apaga.
    pub fn hibern8_automatico(&self, milisegundos: u32) {
        if self.cap & reg::cap::AHIBERN8 == 0 || self.sin_ahit {
            return;
        }
        // Escala 3: unidades de 1 ms en los bits 12:10, cuenta en los 9:0.
        let v = if milisegundos == 0 { 0 } else { 3 << 10 | milisegundos.min(1023) };
        self.r.escribir32(reg::AHIT, v);
    }

    /// Pasa al mayor engranaje de alta velocidad (o PWM) que admitan los dos.
    pub fn subir(&self) -> Result<Modo, Fallo> {
        let carriles_rx = self.leer(pa::CARRILES_RX_CONECTADOS)?;
        let carriles_tx = self.leer(pa::CARRILES_TX_CONECTADOS)?;
        if !(1..=2).contains(&carriles_rx) || carriles_rx != carriles_tx {
            return Err(Fallo::protocolo(format!("UFS: carriles conectados {} y {}", carriles_rx, carriles_tx)));
        }
        let mut alta_rx = true;
        let mut rx = self.leer(pa::MAX_HS)?;
        if rx == 0 {
            (rx, alta_rx) = (self.leer(pa::MAX_PWM)?, false);
        }
        // Lo que puede recibir el aparato es lo que se puede enviar.
        let mut alta_tx = true;
        let mut tx = self.leer_del_aparato(pa::MAX_HS)?;
        if tx == 0 {
            (tx, alta_tx) = (self.leer_del_aparato(pa::MAX_PWM)?, false);
        }
        if rx == 0 || tx == 0 {
            return Err(Fallo::protocolo("UFS: no hay ningún engranaje común"));
        }
        let modo_rx = if alta_rx { reg::RAPIDO } else { reg::LENTO };
        let modo_tx = if alta_tx { reg::RAPIDO } else { reg::LENTO };
        self.fijar(pa::ENGRANAJE_RX, rx)?;
        self.fijar(pa::CARRILES_RX, carriles_rx)?;
        self.fijar(pa::TERMINACION_RX, u32::from(alta_rx))?;
        self.fijar(pa::ENGRANAJE_TX, tx)?;
        self.fijar(pa::CARRILES_TX, carriles_tx)?;
        self.fijar(pa::TERMINACION_TX, u32::from(alta_tx))?;
        if alta_rx || alta_tx {
            self.fijar(pa::SERIE_HS, reg::SERIE_B)?;
            // Desde HS-G4 hace falta la adaptación inicial.
            if self.version >= 0x300 {
                self.fijar(pa::ADAPTACION, if tx >= 4 { 1 } else { 3 })?;
            }
        }
        // Plazos de la capa de enlace, para los dos tráficos.
        for (i, v) in [8191, 65535, 32767, 8191, 65535, 32767].into_iter().enumerate() {
            self.fijar(pa::DATOS_USUARIO + i as u32, v)?;
        }
        self.fijar(pa::LOCAL_FC0, 8191)?;
        self.fijar(pa::LOCAL_TC0, 65535)?;
        self.fijar(pa::LOCAL_AFC0, 32767)?;
        self.fin_energia(dme::SET, is::MODO_ENERGIA, pa::MODO << 16, modo_rx << 4 | modo_tx)?;
        Ok(Modo { engranaje_rx: rx, engranaje_tx: tx, carriles_rx, carriles_tx, alta: alta_rx })
    }
}
