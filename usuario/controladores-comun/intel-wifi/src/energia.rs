//! Encender, apagar y reiniciar el chip.
//!
//! La máquina puede tener quien administre el wifi por su cuenta (Intel ME):
//! antes de nada se le pide, y después de cada reinicio se vuelve a pedir.

use alloc::format;
use alloc::string::String;

use controlador::espera;
use controlador::pci::capacidades::{Capacidades, id};
use controlador::Fallo;

use crate::acceso::es_basura;
use crate::chip::Familia;
use crate::interrupcion::Mascara;
use crate::reg::*;
use crate::transporte::Transporte;

impl Transporte {
    fn pedir_chip(&self) -> bool {
        self.r.cambiar32(HW_IF_CONFIG, 0, IF_PCI_OWN);
        let listo = espera::hasta(50, || self.r.leer32(HW_IF_CONFIG) & IF_PCI_OWN != 0);
        if listo {
            self.r.cambiar32(MBOX_SET, 0, MBOX_OS_ALIVE);
        }
        listo
    }

    /// Espera a ser quien maneja el chip.
    pub(crate) fn tomar_de_la_empresa(&mut self) -> Result<(), Fallo> {
        self.comprobar_presencia()?;
        if self.pedir_chip() {
            return Ok(());
        }
        self.r.cambiar32(DBG_LINK_PWR, 0, LINK_PWR_DISABLED);
        espera::pausa_ms(1);
        for _ in 0..10 {
            self.r.cambiar32(HW_IF_CONFIG, 0, IF_WAKE_ME);
            if espera::hasta(150_000, || self.pedir_chip()) {
                return Ok(());
            }
            self.comprobar_presencia()?;
            espera::pausa_ms(25);
        }
        let v = self.r.leer32(HW_IF_CONFIG);
        let quien = if v & (IF_ME_OWN | IF_AMT) != 0 { "lo tiene la administración remota de la máquina (Intel ME)" } else { "no contesta" };
        Err(Fallo::plazo(&format!("tomar el wifi Intel: {} (HW_IF_CONFIG {:#010x})", quien, v)))
    }

    pub(crate) fn reinicio_sw(&mut self, retomar: bool) -> Result<(), Fallo> {
        if self.mac.familia >= Familia::Bz {
            self.r.cambiar32(GP_CNTRL, 0, GP_BZ_SW_RESET);
            espera::pausa_ms(10);
        } else {
            self.r.cambiar32(RESET, 0, RESET_SW);
            espera::pausa_ms(5);
        }
        if retomar { self.tomar_de_la_empresa() } else { Ok(()) }
    }

    /// Le da reloj al MAC.
    pub(crate) fn activar(&mut self) -> Result<(), Fallo> {
        if self.mac.bisr {
            espera::pausa_ms(2);
        }
        let listo = if self.mac.familia >= Familia::Bz {
            self.r.cambiar32(GP_CNTRL, 0, GP_BZ_ACCESS_REQ | GP_BZ_MAC_INIT);
            GP_BZ_MAC_STATUS
        } else {
            self.r.cambiar32(GP_CNTRL, 0, GP_INIT_DONE);
            GP_CLOCK_READY
        };
        if self.mac.familia == Familia::S8000 {
            espera::pausa_us(2);
        }
        let salida = espera::bits("dar reloj al MAC del wifi Intel", 25_000, listo, listo, || self.r.leer32(GP_CNTRL));
        if self.mac.bisr {
            espera::pausa_us(200);
        }
        if salida.is_err() {
            self.comprobar_presencia()?;
        }
        salida.map(|_| ())
    }

    pub(crate) fn dar_energia(&mut self) -> Result<(), Fallo> {
        if self.mac.familia < Familia::S8000 {
            self.r.cambiar32(GIO_CHICKEN, 0, GIO_DIS_L0S_TIMER);
        }
        self.r.cambiar32(GIO_CHICKEN, 0, GIO_NO_L0S_RX);
        self.r.cambiar32(DBG_HPET_MEM, 0, HPET_MEM_VAL);
        self.r.cambiar32(HW_IF_CONFIG, 0, IF_HAP_WAKE);
        self.r.cambiar32(GIO_REG, 0, GIO_L0S_DISABLED);
        if self.mac.pll {
            self.r.cambiar32(ANA_PLL_CFG, 0, PLL_CFG_VAL);
        }
        self.activar()?;
        if self.mac.modo_agrupar {
            // El oscilador hay que forzarlo, o el agrupado de avisos se cuelga.
            self.con_nic(|t| {
                t.prph(OSC_CLK);
                t.prph(OSC_CLK);
                t.cambiar_prph(OSC_CLK, 0, OSC_CLK_FORCE);
                t.prph(OSC_CLK);
                t.prph(OSC_CLK);
            })?;
        }
        if self.mac.apmg {
            self.con_nic(|t| {
                t.poner_prph(APMG_CLK_EN, APMG_CLK_DMA);
                espera::pausa_us(20);
                t.cambiar_prph(APMG_PCIDEV_STT, 0, APMG_L1_ACT_DIS);
                t.poner_prph(APMG_RTC_INT_STT, APMG_RTC_RFKILL);
            })?;
        }
        self.encendido = true;
        Ok(())
    }

    fn parar_bus(&mut self) {
        let quieto = if self.mac.familia >= Familia::Bz {
            self.r.cambiar32(GP_CNTRL, 0, GP_BZ_STOP_MASTER);
            let q = espera::hasta(100, || self.r.leer32(GP_CNTRL) & GP_BZ_MASTER_DISABLED != 0);
            espera::pausa_ms(10);
            q
        } else {
            self.r.cambiar32(RESET, 0, RESET_STOP_MASTER);
            espera::hasta(100, || self.r.leer32(RESET) & RESET_MASTER_DISABLED != 0)
        };
        if !quieto {
            self.nota(String::from("el chip no confirmó en 100 µs que dejó de usar el bus"));
        }
    }

    fn quitar_energia(&mut self, irse: bool) -> Result<(), Fallo> {
        if irse {
            if !self.encendido {
                self.dar_energia()?;
            }
            // Avisa a quien administre la máquina que el chip queda libre.
            if self.mac.familia == Familia::S7000 {
                self.modificar_prph(APMG_PCIDEV_STT, 0, APMG_WAKE_ME)?;
            } else if self.mac.familia >= Familia::S8000 {
                self.r.cambiar32(DBG_LINK_PWR, 0, LINK_PWR_DISABLED);
                self.r.cambiar32(HW_IF_CONFIG, 0, IF_WAKE_ME | IF_WAKE_ME_PCIE);
                espera::pausa_ms(1);
                self.r.cambiar32(DBG_LINK_PWR, LINK_PWR_DISABLED, 0);
            }
            espera::pausa_ms(5);
        }
        self.encendido = false;
        self.parar_bus();
        if self.mac.cristal_lp {
            return self.soltar_cristal();
        }
        self.reinicio_sw(false)?;
        let apagar = if self.mac.familia >= Familia::Bz { GP_BZ_MAC_INIT } else { GP_INIT_DONE };
        self.r.cambiar32(GP_CNTRL, apagar, 0);
        Ok(())
    }

    fn shr(&self, d: u32) -> u32 {
        self.r.escribir32(HEEP_CTRL, d & 0xffff | 2 << 28);
        self.r.leer32(HEEP_DATA)
    }

    fn poner_shr(&self, d: u32, v: u32) {
        self.r.escribir32(HEEP_DATA, v);
        self.r.escribir32(HEEP_CTRL, d & 0xffff | 3 << 28);
    }

    /// El 7260 apagado dejaría el cristal gastando: se le enseña a soltarlo.
    fn soltar_cristal(&mut self) -> Result<(), Fallo> {
        self.r.cambiar32(GP_CNTRL, 0, GP_XTAL_ON);
        if let Err(f) = self.reinicio_sw(true).and_then(|_| self.activar()) {
            self.r.cambiar32(GP_CNTRL, GP_XTAL_ON, 0);
            return Err(f);
        }
        self.modificar_prph(APMG_PCIDEV_STT, APMG_PERSIST_DIS, 0)?;
        let cristal = self.shr(SHR_XTAL_CFG);
        self.poner_shr(SHR_XTAL_CFG, cristal | SHR_XTAL_ON);
        self.reinicio_sw(true)?;
        self.poner_shr(SHR_GP1, self.shr(SHR_GP1) | SHR_GP1_XTAL_LP | SHR_GP1_CHICKEN);
        self.poner_shr(SHR_DL_CFG, self.shr(SHR_DL_CFG) & !SHR_DL_CLOCK_UP);
        self.r.cambiar32(HW_IF_CONFIG, 0, IF_PERSISTENCE);
        self.r.cambiar32(GP_CNTRL, GP_INIT_DONE, 0);
        self.r.cambiar32(MONITOR_CFG, 0, MONITOR_XTAL);
        self.r.cambiar32(GP_CNTRL, GP_XTAL_ON, 0);
        espera::pausa_us(10);
        self.poner_shr(SHR_XTAL_CFG, cristal & !SHR_XTAL_ON);
        Ok(())
    }

    /// Alimentación principal y no la auxiliar (solo donde hay APMG).
    pub(crate) fn alimentacion_principal(&mut self) -> Result<(), Fallo> {
        if self.mac.apmg { self.modificar_prph(APMG_PS_CTRL, APMG_PWR_SRC, 0) } else { Ok(()) }
    }

    /// Deja el chip encendido y sin firmware, con el interruptor vigilado.
    pub fn abrir_chip(&mut self) -> Result<(), Fallo> {
        self.comprobar_presencia()?;
        self.tomas = 0;
        self.tomar_de_la_empresa()?;
        self.quitar_persistencia()?;
        self.reinicio_sw(true)?;
        if self.mac.familia == Familia::S22000 && self.mac.integrado {
            self.forzar_ahorro()?;
        }
        self.dar_energia()?;
        self.repartir_causas()?;
        self.abrir(Mascara::Radio);
        Ok(())
    }

    /// Un chip que quedó en modo persistente no se reinicia de verdad.
    fn quitar_persistencia(&mut self) -> Result<(), Fallo> {
        let proteccion = match self.mac.familia {
            Familia::S9000 => PREG_WPROT_9000,
            Familia::S22000 => PREG_WPROT_22000,
            _ => return Ok(()),
        };
        // Todavía sin reloj: se lee sin despertar al chip.
        let hpm = self.umac(HPM_DEBUG);
        if es_basura(hpm) || hpm & HPM_PERSISTENCE == 0 {
            return Ok(());
        }
        if self.umac(proteccion) & PREG_WFPM_ACCESS != 0 {
            return Err(Fallo::protocolo("el wifi Intel quedó en modo persistente y no deja quitarlo: hay que cortarle la corriente"));
        }
        self.poner_umac(HPM_DEBUG, hpm & !HPM_PERSISTENCE);
        Ok(())
    }

    fn forzar_ahorro(&mut self) -> Result<(), Fallo> {
        self.activar()?;
        self.con_nic(|t| {
            t.cambiar_prph(HPM_HIPM_GEN, 0, HPM_FORCE_ACTIVE);
            espera::pausa_us(20);
            t.cambiar_prph(HPM_HIPM_GEN, 0, HPM_PG_EN | HPM_SLP_EN);
            espera::pausa_us(20);
            t.cambiar_prph(HPM_HIPM_GEN, HPM_FORCE_ACTIVE, 0);
        })?;
        self.reinicio_sw(true)
    }

    /// Le pide al firmware que se calle ordenadamente antes de reiniciarlo.
    fn saludar_reinicio(&mut self) {
        self.vistas.fin_reinicio = false;
        self.vistas.error_firmware = false;
        let pedido = match self.mac.familia {
            f if f < Familia::Ax210 => self.escribir_umac(UREG_NIC_NMI, NIC_NMI_RESET),
            Familia::Ax210 => self.escribir_umac(UREG_DOORBELL, DOORBELL_RESET),
            _ => {
                self.r.escribir32(DOORBELL_VECTOR, DOORBELL_RESET);
                Ok(())
            }
        };
        if let Err(f) = pedido {
            self.nota(f.texto);
            return;
        }
        let contesto = espera::hasta(200_000, || {
            self.mirar();
            self.vistas.fin_reinicio || self.vistas.error() || self.ausente
        });
        if !contesto || !self.vistas.fin_reinicio {
            self.nota(String::from("el firmware no confirmó en 200 ms que se detenía; se reinicia igual"));
        }
        if self.mac.familia >= Familia::Ax210 {
            let _ = self.modificar_prph(IMR_UREG_CHICK, 0, UREG_HALT_UMAC);
        }
    }

    /// Detiene al firmware y deja el chip apagado, con el interruptor vigilado.
    /// Lo que iba en camino se pierde.
    pub fn parar(&mut self) -> Result<(), Fallo> {
        if !self.ausente && self.firmware_vivo && self.trato.saluda_reinicio && !self.caido {
            self.saludar_reinicio();
        }
        self.firmware_vivo = false;
        if self.ausente {
            self.soltar_memoria();
            return Ok(());
        }
        self.cerrar();
        if core::mem::take(&mut self.encendido) {
            if !self.mac.gen2() {
                self.parar_tx();
            }
            self.parar_rx();
            if self.mac.apmg {
                let _ = self.escribir_prph(APMG_CLK_DIS, APMG_CLK_DMA);
                espera::pausa_us(5);
            }
        }
        self.tomas = 0;
        let pedido = if self.mac.familia >= Familia::Bz { GP_BZ_ACCESS_REQ } else { GP_ACCESS_REQ };
        self.r.cambiar32(GP_CNTRL, pedido, 0);
        self.quitar_energia(false)?;
        // Reiniciado el chip, ya nadie lee esa memoria.
        self.soltar_memoria();
        self.reinicio_sw(true)?;
        self.repartir_causas()?;
        self.cerrar();
        self.abrir(Mascara::Radio);
        self.caido = false;
        Ok(())
    }

    /// Puede levantar la señal PCI que despierta a la máquina (PME desde D3).
    pub fn puede_despertar(&self) -> bool {
        self.pme().is_ok_and(|(_, puede)| puede & PME_D3_CALIENTE != 0)
    }

    /// Dónde está la capacidad de energía de PCI y desde qué estados da PME.
    fn pme(&self) -> Result<(u32, u16), Fallo> {
        let c = Capacidades::de(&self.aparato);
        let en = c.buscar(id::ENERGIA)?.ok_or_else(|| Fallo::no_soportado("PME (sin capacidad de energía PCI)"))?;
        Ok((en, c.leer16(en + 2)?))
    }

    /// Lo deja dormido con el firmware despierto, ya con la orden `D3_CONFIG`
    /// contestada. Su memoria sigue prestada hasta `parar`.
    pub fn velar(&mut self) -> Result<(), Fallo> {
        // Que el reinicio de PCI al salir de D3 no se lleve al firmware.
        self.r.cambiar32(HW_IF_CONFIG, 0, IF_PERSISTENCE);
        let hecho = self.dormir_velando();
        if hecho.is_err() {
            self.r.cambiar32(HW_IF_CONFIG, IF_PERSISTENCE, 0);
        }
        hecho
    }

    fn dormir_velando(&mut self) -> Result<(), Fallo> {
        let (en, puede) = self.pme()?;
        if self.mac.familia >= Familia::Ax210 {
            if self.mac.familia == Familia::Ax210 {
                self.escribir_umac(UREG_DOORBELL, DOORBELL_SUSPEND)?;
            } else {
                self.r.escribir32(IPC_SLEEP_CONTROL, IPC_SLEEP_SUSPEND);
            }
            let listo = espera::hasta(2_000_000, || {
                self.mirar();
                self.sueno() == Some(SUENO_DORMIDO) || self.vistas.error() || self.ausente
            });
            if self.vistas.error() {
                return Err(Fallo::protocolo("el firmware falló al quedarse velando"));
            }
            if !listo || self.ausente {
                return Err(Fallo::plazo("que el firmware quede velando"));
            }
        }
        if self.mac.apmg && puede & PME_D3_FRIO != 0 {
            self.modificar_prph(APMG_PS_CTRL, APMG_PWR_SRC, APMG_PWR_VAUX)?;
        }
        self.cerrar();
        self.tomas = 0;
        let soltar = if self.mac.familia >= Familia::Bz { GP_BZ_ACCESS_REQ | GP_BZ_MAC_INIT } else { GP_ACCESS_REQ | GP_INIT_DONE };
        self.r.cambiar32(GP_CNTRL, soltar, 0);
        self.firmware_vivo = false;
        // PME habilitada y D3; un PME viejo se borra escribiéndole un uno.
        let c = Capacidades::de(&self.aparato);
        let control = c.leer16(en + 4)? & !(PME_HABILITADA | PME_ESTADO);
        // Primero en 0: el núcleo toma el paso a 1 como el pedido de despertar,
        // y el firmware pudo dejarla puesta.
        c.escribir16(en + 4, control)?;
        c.escribir16(en + 4, control | PME_ESTADO | PME_HABILITADA | 3)
    }

    /// La máquina volvió: lo saca de D3 y dice si fue él quien la despertó. Falta
    /// reiniciarlo.
    pub fn dejar_vela(&mut self) -> Result<bool, Fallo> {
        let (en, _) = self.pme()?;
        let c = Capacidades::de(&self.aparato);
        let control = c.leer16(en + 4)?;
        c.escribir16(en + 4, control & !PME_HABILITADA | PME_ESTADO)?;
        c.despertar()?;
        self.r.cambiar32(HW_IF_CONFIG, IF_PERSISTENCE, 0);
        self.quitar_persistencia()?;
        Ok(control != u16::MAX && control & PME_ESTADO != 0)
    }

    /// Lo suelta del todo: para quitar el módulo o dormir la máquina.
    pub fn irse(&mut self) -> Result<(), Fallo> {
        let salida = self.parar();
        if self.ausente {
            return Ok(());
        }
        self.cerrar();
        let salida = salida.and_then(|_| self.quitar_energia(true));
        self.cerrar();
        salida
    }
}

impl Drop for Transporte {
    fn drop(&mut self) {
        // Que el chip deje de escribir antes de que se suelte su memoria.
        let _ = self.irse();
        let _ = self.aparato.bus_maestro(false);
    }
}
