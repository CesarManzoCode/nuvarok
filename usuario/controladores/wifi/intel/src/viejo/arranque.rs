//! Arrancar un 7000, 8000 o 9000. Son dos firmware: el de arranque lee la memoria
//! de fábrica y calibra la radio; el de trabajo se carga después y recibe esa
//! calibración.

use alloc::format;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::familias::wifi::Evento;
use intel_wifi::tasas::Escrita;
use intel_wifi::{Arma, Clase, Familia, Transporte, en16, reg};

use super::{Calibrado, estaciones::Alta};
use crate::chip::Chip;
use crate::region::EL_QUE_RIGE;

const VIDA_US: u64 = 2_000_000;
const CALIBRAR_US: i64 = 2_000_000;

/// Las partes de la calibración, en el orden en que las quiere el firmware.
const CONFIGURACION: u16 = 1;
const SIN_CANAL: u16 = 2;
const PAPD: u16 = 4;
const POTENCIA: u16 = 5;

/// Que un apagado temprano no reinicie el chip.
const SIN_REINICIO_TEMPRANO: u32 = 0x0040_0000;

/// La cola y el FIFO con que el firmware manda sondas al buscar, y el MAC que no
/// es de nadie.
const COLA_AUXILIAR: usize = 1;
const FIFO_AUXILIAR: u8 = 5;
const MAC_AUXILIAR: u8 = 4;

impl Chip {
    pub fn arrancar_viejo(&mut self, primera: bool) -> Result<(), Fallo> {
        self.escrita = Escrita::V1;
        self.calibrar(primera).map_err(|f| f.en("calibrar la radio"))?;
        self.t.parar()?;

        self.cargar_viejo(Clase::Normal)?;
        self.dar_paginas()?;
        if !self.u.api(68) {
            self.fijar_fifo(None)?;
        }
        self.orden(0, 0x98, Arma::nueva().w(u32::from(self.antenas_tx)))?;
        self.dar_calibracion()?;
        self.configurar_radio(Clase::Normal)?;
        self.convivir()?;
        if self.u.capa(37) {
            self.decir_plataforma()?;
        }
        if self.u.capa(12) {
            // Las órdenes van por la cola 0.
            self.orden(5, 0x00, Arma::nueva().w(0))?;
        }
        self.poner_auxiliar()?;
        if self.u.capa(75) {
            self.orden(4, 0x04, Arma::nueva().w(0).ceros(16))?;
        } else {
            self.viejo.freno_min = if matches!(self.m.dispositivo, 0x095a | 0x095b | 0x3165 | 0x3166 | 0x24fb) { self.plataforma.freno() } else { 0 };
            self.viejo.freno = self.viejo.freno_min;
            self.orden(0, 0x7e, Arma::nueva().w(self.viejo.freno))?;
        }
        if self.u.capa(76) {
            // Hasta 2 W sin frenarse.
            self.orden(4, 0x03, Arma::nueva().w(1).w(self.plataforma.presupuesto(2000)).w(0))?;
        }
        self.energia_aparato()?;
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
        if self.u.capa(2) {
            self.preparar_busqueda()?;
        }
        self.medir_fifos();
        self.limitar()
    }

    /// Carga una de las dos imágenes y espera a que viva.
    fn cargar_viejo(&mut self, clase: Clase) -> Result<(), Fallo> {
        self.t.abrir_chip()?;
        let radio = self.u.radio.unwrap_or(0);
        let mac = self.m.mac;
        // El firmware lee de aquí qué radio y qué paso del chip tiene.
        let mut quien = self.t.id.revision & 0xf | (radio & 3) << 10 | (radio >> 2 & 3) << 14 | (radio >> 4 & 3) << 12;
        if mac.familia < Familia::S8000 {
            quien |= reg::IF_RADIO_SI;
        }
        let todo = reg::IF_MAC_DASH | reg::IF_MAC_STEP | reg::IF_PHY_TYPE | reg::IF_PHY_DASH | reg::IF_PHY_STEP | reg::IF_RADIO_SI | reg::IF_MAC_SI;
        self.t.cargar(&self.u, clase, &|t: &mut Transporte| {
            t.registros().cambiar32(reg::HW_IF_CONFIG, todo, quien);
            if mac.apmg {
                t.modificar_prph(reg::APMG_PS_CTRL, 0, SIN_REINICIO_TEMPRANO)?;
            }
            Ok(())
        })?;
        let vida = self.t.esperar_vida(VIDA_US)?;
        self.leer_vida(&vida.datos).map(drop)
    }

    /// Corre el firmware de arranque y guarda lo que calibró.
    fn calibrar(&mut self, primera: bool) -> Result<(), Fallo> {
        self.cargar_viejo(Clase::Inicio)?;
        if self.m.mac.familia < Familia::S8000 {
            self.convivir()?;
        }
        if primera {
            self.nvm = self.leer_nvm_vieja()?;
            self.elegir_antenas();
        }
        self.orden(0, 0x98, Arma::nueva().w(u32::from(self.antenas_tx)))?;
        self.configurar_radio(Clase::Inicio)?;
        let fin = monotonico().saturating_add(CALIBRAR_US * 1000);
        loop {
            let queda = (fin.saturating_sub(monotonico()) / 1000).max(0) as u64;
            let p = self.t.esperar_uno("la calibración de la radio", queda, |p| p.es(0, 0x04) || p.es(0, 0x6b))?;
            if p.es(0, 0x04) {
                return Ok(());
            }
            let (tipo, largo) = (en16(&p.datos, 0), usize::from(en16(&p.datos, 2)));
            let Some(datos) = p.datos.get(4..4 + largo).filter(|_| matches!(tipo, CONFIGURACION | SIN_CANAL | PAPD | POTENCIA)) else {
                self.diario.anotar(format!("calibración de tipo {} con {} bytes en {}: se deja", tipo, largo, p.datos.len()));
                continue;
            };
            // Las que van por canal dicen primero de cuál grupo son.
            let grupo = if matches!(tipo, PAPD | POTENCIA) { en16(datos, 0) } else { 0 };
            let datos = datos.to_vec();
            self.viejo.calibrado.retain(|c| (c.tipo, c.grupo) != (tipo, grupo));
            self.viejo.calibrado.push(Calibrado { tipo, grupo, datos });
        }
    }

    /// `PHY_DB`: al firmware de trabajo, lo que calibró el otro.
    fn dar_calibracion(&mut self) -> Result<(), Fallo> {
        for tipo in [CONFIGURACION, SIN_CANAL] {
            if !self.viejo.calibrado.iter().any(|c| c.tipo == tipo) {
                return Err(Fallo::protocolo(format!("el firmware de arranque no dio la calibración de tipo {}", tipo)));
            }
        }
        self.viejo.calibrado.sort_by_key(|c| (c.tipo, c.grupo));
        for c in &self.viejo.calibrado {
            let mut a = Arma::nueva();
            a.h(c.tipo).h(c.datos.len() as u16).bytes(&c.datos);
            self.t.orden(0, 0x6c, &a.0).map_err(|f| f.en("entregar la calibración"))?;
        }
        Ok(())
    }

    /// `FW_PAGING_BLOCK`: dónde quedó en memoria lo que el firmware no tiene adentro.
    fn dar_paginas(&mut self) -> Result<(), Fallo> {
        let Some((donde, ultimas)) = self.t.poner_paginas(&self.u, Clase::Normal)? else { return Ok(()) };
        if donde.len() > 33 {
            return Err(Fallo::protocolo(format!("el firmware pagina en {} bloques", donde.len() - 1)));
        }
        let mut a = Arma::nueva();
        // Firmadas, encendidas y en bloques de 2^15 bytes.
        a.w(1 << 9 | 1 << 8 | ultimas).w(15).w(donde.len() as u32 - 1);
        for d in &donde {
            a.w((*d >> 12) as u32);
        }
        self.orden(0, 0x4f, a.hasta(12 + 4 * 33)).map(drop)
    }

    /// La estación con que el firmware busca por su cuenta.
    fn poner_auxiliar(&mut self) -> Result<(), Fallo> {
        let sta = self.sta_libre()?;
        self.encender_cola(COLA_AUXILIAR, sta, 8, FIFO_AUXILIAR, 0, false, 64)?;
        self.dar_alta(&Alta { mac: MAC_AUXILIAR, sta, clase: super::estaciones::AUXILIAR, sin_agregar: 0xffff, colas: 1 << COLA_AUXILIAR, ..Alta::default() })?;
        self.viejo.auxiliar = Some(sta);
        Ok(())
    }
}
