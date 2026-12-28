//! Cargar el firmware de 22000 en adelante y dejarlo listo: señal de vida, datos
//! de la plataforma (PNVM), primera configuración y lo que vale para todo el chip.

use alloc::format;
use alloc::string::String;

use controlador::Fallo;
use controlador::familias::wifi::Evento;
use intel_wifi::tasas::Escrita;
use intel_wifi::ucode::{buscar_pnvm, buscar_reducida};
use intel_wifi::transporte::Trato;
use intel_wifi::{Arma, Clase, Familia, Ucode, en16, en32};

use crate::chip::Chip;
use crate::modelos::Radio;
use crate::region::EL_QUE_RIGE;

const VIDA_US: u64 = 2_000_000;
const VIVO: u16 = 0xcafe;
/// El bit con que las direcciones de los registros de error dicen «por caché».
const POR_CACHE: u32 = 0xc000_0000;
/// El SKU no llega a 320 MHz ni a 4096-QAM.
const SKU_RECORTADO: u32 = 1 << 25;

/// Cómo se habla con los firmware de 22000 en adelante.
pub fn trato(u: &Ucode) -> Trato {
    Trato { cola_ordenes: 0, fifo_ordenes: 7, cabecera_ancha: true, saluda_reinicio: u.capa(57), activa_planificador: false, pnvm_en_trozos: u.capa(32) }
}

impl Chip {
    /// Arranca el firmware y lo configura. `primera`: solo para saber qué es, sin
    /// dejarlo listo para el aire.
    pub fn arrancar(&mut self, primera: bool) -> Result<(), Fallo> {
        self.corre = false;
        if self.nuevo() {
            self.arrancar_nuevo(primera)?;
        } else {
            self.arrancar_viejo(primera)?;
        }
        self.recoger_notas();
        self.corre = true;
        Ok(())
    }

    fn arrancar_nuevo(&mut self, primera: bool) -> Result<(), Fallo> {
        self.t.abrir_chip()?;
        self.t.cargar(&self.u, Clase::Normal, &|_| Ok(()))?;
        let vida = self.t.esperar_vida(VIDA_US)?;
        let sku = self.leer_vida(&vida.datos)?;
        self.entregar_plataforma(sku)?;

        // Qué configura el equipo: la radio (wifi 7) o la memoria de fábrica.
        let siete = self.siete();
        let inicio = if siete { 1 << 2 } else { 1 << 1 | if self.m.una_tx { 1 << 2 } else { 0 } };
        self.orden(2, 0x03, Arma::nueva().w(inicio))?;
        if !siete {
            self.orden(0x0c, 0x00, Arma::nueva().w(0))?;
        }
        if siete || self.m.una_tx {
            self.configurar_radio(Clase::Normal)?;
        }
        self.t.esperar_aviso(0, 0x04, VIDA_US)?;

        if primera {
            self.nvm = self.leer_nvm()?;
            self.elegir_antenas();
        }
        self.escrita = Escrita::de_envio(self.v(1, 0x1c, 9));
        self.mandar_permisos()?;
        if self.region_propia() {
            let cambio = self.pedir_pais(*b"ZZ", EL_QUE_RIGE)?;
            if cambio && !primera {
                let pais = self.pais;
                self.evento(Evento::Region { pais });
            }
        }
        if primera {
            self.armar_capacidades();
            return Ok(());
        }
        self.configurar_todo()
    }

    /// Entiende la señal de vida: dónde deja sus errores y qué SKU es.
    pub fn leer_vida(&mut self, d: &[u8]) -> Result<[u32; 3], Fallo> {
        let version = self.u.version_aviso(0, 0x01, if self.nuevo() { 6 } else { 3 });
        let estado = en16(d, 0);
        let (umac, dos) = if version >= 5 { (100, true) } else { (52, false) };
        let minimo = if version >= 5 { 128 } else { 68 };
        if d.len() < minimo {
            return Err(Fallo::protocolo(format!("la señal de vida trae {} bytes y no {} (versión {})", d.len(), minimo, version)));
        }
        self.t.tablas.lmac[0] = en32(d, 4 + 16);
        if dos {
            self.t.tablas.lmac[1] = en32(d, 52 + 16);
        }
        self.t.tablas.umac = en32(d, umac + 8) & !POR_CACHE;
        if self.t.tablas.umac == 0 {
            self.t.tablas.umac = self.u.errores_umac & !POR_CACHE;
        }
        self.diario.anotar(format!(
            "firmware vivo: LMAC {}.{}, UMAC {}.{} (estado {:#06x})",
            en32(d, 4),
            en32(d, 8),
            en32(d, umac),
            en32(d, umac + 4),
            estado
        ));
        if estado != VIVO {
            return Err(Fallo::protocolo(format!("el firmware arrancó pero dice que no está bien ({:#06x})", estado)));
        }
        Ok(if dos { [en32(d, 116), en32(d, 120), en32(d, 124)] } else { [0; 3] })
    }

    /// Los datos de la plataforma: del archivo del firmware o del suyo aparte.
    fn entregar_plataforma(&mut self, sku: [u32; 3]) -> Result<(), Fallo> {
        if self.m.mac.familia < Familia::Ax210 || sku == [0; 3] {
            return Ok(());
        }
        self.recortado = self.m.radio == Radio::Fm && sku[0] & SKU_RECORTADO != 0;
        let (mac, radio) = (self.t.id.tipo_mac(), self.t.id.tipo_radio());
        let propio = self.u.pnvm();
        let hallado = if !propio.is_empty() {
            buscar_pnvm(propio, sku, mac, radio)
        } else if let Some(nombre) = &self.m.pnvm {
            self.archivos.leer(nombre).and_then(|d| buscar_pnvm(&d, sku, mac, radio))
        } else {
            Ok(None)
        };
        let p = match hallado {
            Ok(Some(p)) => {
                self.diario.anotar(format!("PNVM {:#x}", p.version));
                Some(p)
            }
            Ok(None) => {
                self.diario.avisar(format!("no hay PNVM para el SKU {:08x} {:08x} {:08x}: sigue con lo de fábrica", sku[0], sku[1], sku[2]));
                None
            }
            Err(f) => {
                self.diario.avisar(format!("PNVM: {}: sigue con lo de fábrica", f));
                None
            }
        };
        let reducida = match self.plataforma.reducida() {
            Ok(Some(d)) => buscar_reducida(d, sku).unwrap_or_else(|f| {
                self.diario.avisar(format!("la potencia reducida del equipo: {}", f));
                None
            }),
            Ok(None) => None,
            Err(f) => {
                self.diario.avisar(format!("la potencia reducida del equipo: {}", f));
                None
            }
        };
        let estado = self.t.entregar_pnvm(p.as_ref(), reducida.as_ref()).map_err(|f| f.en("entregar el PNVM"))?;
        if estado != 0 {
            self.diario.anotar(format!("el firmware contestó {:#x} al PNVM", estado));
        }
        Ok(())
    }

    /// `PHY_CONFIGURATION`: la radio, sus antenas y qué calibrar.
    pub fn configurar_radio(&mut self, clase: Clase) -> Result<(), Fallo> {
        let base = self.u.radio.unwrap_or(0) & !(0xff << 16);
        let c = self.u.calibrar(clase);
        let mut a = Arma::nueva();
        a.w(base | self.m.radio_extra | u32::from(self.antenas_tx & 0xf) << 16 | u32::from(self.antenas_rx & 0xf) << 20).w(c.flujo).w(c.evento);
        if self.v(0, 0x6a, 1) >= 3 {
            for f in self.plataforma.filtros {
                a.w(f);
            }
        }
        self.orden(0, 0x6a, &a)?;
        Ok(())
    }

    /// Lo que vale para todo el chip, con el firmware ya calibrado.
    fn configurar_todo(&mut self) -> Result<(), Fallo> {
        let siete = self.siete();
        if !self.u.api(68) {
            self.fijar_fifo(None)?;
        }
        self.orden(0, 0x98, Arma::nueva().w(u32::from(self.antenas_tx)))?;
        self.convivir()?;
        if siete || self.u.capa(37) {
            self.decir_plataforma()?;
        }
        if self.u.capa(12) && !siete {
            // Sin colas repartidas de antemano; la de órdenes es la 0.
            self.orden(5, 0x00, Arma::nueva().w(0))?;
        }
        if siete || self.u.capa(75) {
            self.orden(4, 0x04, Arma::nueva().w(0).ceros(16))?;
        }
        if siete || self.u.capa(76) {
            let presupuesto = match self.m.radio {
                Radio::Jf => 2000,
                Radio::Hr => 2400,
                Radio::Gf if self.m.doble => 5200,
                Radio::Gf => 2880,
                Radio::Fm => 3450,
                _ => 5550,
            };
            let presupuesto = self.plataforma.presupuesto(presupuesto);
            self.orden(4, 0x03, Arma::nueva().w(1).w(presupuesto).w(0))?;
        }
        self.energia_aparato()?;
        self.preparar_busqueda()?;
        self.medir_fifos();
        self.limitar()
    }

    /// El firmware reparte el aire de 2.4 GHz con el Bluetooth.
    pub fn convivir(&mut self) -> Result<(), Fallo> {
        let modulos = u32::from(self.siete() || self.u.capa(67)) | 0x10;
        self.orden(0, 0x9b, Arma::nueva().w(1).w(modulos))?;
        Ok(())
    }

    /// Cómo está puesto el chip en la máquina y cuánto tarda su cristal.
    pub fn decir_plataforma(&mut self) -> Result<(), Fallo> {
        let mut banderas = 0;
        if !self.m.mac.integrado {
            banderas |= 1;
        } else {
            banderas |= self.m.demora_ltr << 2;
        }
        if self.m.cristal_lento && self.v(1, 0x0d, 0) >= 2 {
            banderas |= 2;
        }
        self.orden(2, 0x01, Arma::nueva().w(banderas).w(self.m.cristal_us))?;
        Ok(())
    }

    /// Cuánto puede dormir el chip con tramas en su FIFO, según a qué esté unido
    /// (los flujos del punto; 0 si no tiene HT).
    pub fn fijar_fifo(&mut self, flujos: Option<u8>) -> Result<(), Fallo> {
        let mut a = Arma::nueva();
        let (estado, marca) = match flujos {
            None => (3, 8192),
            Some(0) => (1, 4096),
            Some(1) => (1, 6144),
            Some(2) => (1, 8192),
            Some(_) => (1, 6144),
        };
        a.w(estado).w(4096).w(marca);
        for _ in 0..10 {
            a.w(1_000_000);
        }
        // Una de ida, agregadas, de grupo, acuses por bloque y reintentos.
        for n in 0..5 {
            match (flujos, n) {
                (None, _) => a.w(400).w(160),
                (_, 2) => a.w(10016).w(2016),
                _ => a.w(2016).w(320),
            };
        }
        self.orden(0, 0xd1, &a)?;
        Ok(())
    }

    /// El firmware que toca, ya leído.
    pub fn letrero(&self) -> String {
        format!("{} ({})", self.u.nombre, if self.u.version.is_empty() { &self.u.letrero } else { &self.u.version })
    }
}
