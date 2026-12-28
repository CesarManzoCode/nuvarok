//! Lo que ahorra y lo que calienta: cuánto duerme el chip entre balizas, qué
//! balizas entrega, su temperatura y el reparto del aire con el Bluetooth.

use alloc::format;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::familias::wifi::{Acceso, Ahorro, Modo};
use intel_wifi::{Arma, Familia, Paq, en16, en32};

use crate::chip::Chip;

mod bandera {
    pub const AHORRA: u16 = 1;
    pub const DUERME: u16 = 2;
    pub const SALTA_DTIM: u16 = 4;
    pub const DORMITA: u16 = 0x20;
    pub const AVANZADO: u16 = 0x200;
    pub const UAPSD_CON_CUIDADO: u16 = 0x1000;
    pub const UNA_ANTENA: u16 = 0x4000;
}

/// Cuánto espera para volver a prender tras apagarse por calor.
const ENFRIAR: i64 = 5_000_000_000;

/// Cuánto frena los envíos por cada grado que se acerca al tope, en µs.
const FRENOS: [u32; 6] = [200, 600, 1200, 2000, 4000, 10000];

impl Chip {
    /// El chip puede dormirse cuando no hace nada.
    pub fn energia_aparato(&mut self) -> Result<(), Fallo> {
        if !self.siete() && !self.u.capa(50) && self.avisa_latencia() {
            // La tolerancia a esperas que se le dice al bus.
            self.orden(0, 0xee, Arma::nueva().w(1).ceros(28))?;
        }
        self.orden(0, 0x77, Arma::nueva().h(1).h(0)).map(drop)
    }

    /// El sistema encendió los avisos de latencia (LTR) de este aparato PCIe.
    fn avisa_latencia(&self) -> bool {
        let leer = |en: usize| self.t.aparato().config_leer(en as u32, 1).unwrap_or(0) as usize;
        let mut c = leer(0x34) & 0xfc;
        for _ in 0..48 {
            if c < 0x40 {
                return false;
            }
            if leer(c) == 0x10 {
                return leer(c + 0x29) & 4 != 0;
            }
            c = leer(c + 1) & 0xfc;
        }
        false
    }

    pub fn poner_ahorro(&mut self, interfaz: u8, a: &Ahorro) -> Result<(), Fallo> {
        let i = self.inter(interfaz)?;
        self.interfaces[i].ahorro = *a;
        self.energia_mac(i)?;
        self.revisar_antenas();
        Ok(())
    }

    /// Le dice al firmware cómo ahorra una interfaz de estación. Se manda otra vez
    /// cuando cambia la asociación, el DTIM o lo que pidió el servicio.
    pub fn energia_mac(&mut self, i: usize) -> Result<(), Fallo> {
        let x = &self.interfaces[i];
        if x.i.modo != Modo::Estacion {
            return Ok(());
        }
        let Some(l) = x.enlaces.iter().find(|e| e.activo).or(x.enlaces.first()) else { return Ok(()) };
        let (dtim, intervalo) = (u32::from(l.datos.dtim.max(1)), u32::from(l.datos.intervalo.max(1)));
        let vive = (3 * dtim * intervalo * 1024).div_ceil(1_000_000).max(25);
        let a = x.ahorro;
        let version = self.v(0, 0xa9, 1);
        let duerme = a.activo && self.unida(i);

        let mut marcas = bandera::AHORRA;
        let (mut espera, mut salta, mut tid, mut acs, mut uapsd) = (0, 0u8, 0u8, 0u8, false);
        if duerme {
            marcas |= bandera::DUERME;
            if version >= 2 || self.siete() {
                marcas |= bandera::UNA_ANTENA;
            }
            espera = if a.espera_ms == 0 { 100_000 } else { u32::from(a.espera_ms).clamp(10, 2000) * 1000 };
            if a.dormir_dtims > 1 {
                marcas |= bandera::SALTA_DTIM;
                salta = a.dormir_dtims;
            }
            // Los bits del aire llevan fondo y normal al revés que el firmware.
            acs = a.uapsd & 3 | (a.uapsd & 4) << 1 | (a.uapsd & 8) >> 1;
            uapsd = acs != 0 && self.u.banderas & 1 << 24 != 0;
            if uapsd {
                marcas |= bandera::AVANZADO;
                // Avisa con la más alta que no pida permiso al punto.
                for (bit, ac, t) in [(1, Acceso::Voz, 6), (2, Acceso::Video, 5), (4, Acceso::Normal, 0), (8, Acceso::Fondo, 1)] {
                    if acs & bit != 0 && !l.datos.edca[ac as usize].admision {
                        tid = t;
                        break;
                    }
                }
            } else {
                acs = 0;
            }
        }
        let mut c = Arma::nueva();
        c.w(u32::from(x.fw));
        if version >= 3 {
            c.h(marcas).h(vive as u16).w(espera).w(espera).b(0).b(salta).b(tid).b(acs);
        } else {
            let dormita = uapsd && acs == 0xf;
            if uapsd {
                marcas |= bandera::UAPSD_CON_CUIDADO | if dormita { bandera::DORMITA } else { 0 };
            }
            let espera_u = if uapsd { 50_000 } else { 0 };
            c.h(marcas).h(vive as u16).w(espera).w(espera).w(espera_u).w(espera_u).b(0).b(salta);
            c.h(if dormita { 25 } else { 0 }).h(if dormita { 50 } else { 0 }).b(0).b(tid).b(acs);
            if uapsd {
                // 3: todas las tramas de cada periodo.
                c.b(3).b(if dormita { 30 } else { 20 }).b(if dormita { 20 } else { 8 }).b(50).b(50);
            } else {
                c.ceros(5);
            }
            c.b(0).b(0);
        }
        self.orden(0, 0xa9, &c)?;
        self.filtrar_balizas(i, duerme)
    }

    /// Asociada, el firmware solo entrega las balizas que cambian y deja de oír una
    /// en cuanto ve que no trae nada para esta máquina.
    fn filtrar_balizas(&mut self, i: usize, corta: bool) -> Result<(), Fallo> {
        let x = &self.interfaces[i];
        let si = self.unida(i) && x.enlaces.iter().any(|e| e.activo && e.datos.dtim != 0);
        let mut c = Arma::nueva();
        if si {
            c.w(5).w(1).w(72).w(112).w(1).w(5).w(1).w(0).w(0).w(6).w(u32::from(corta || self.siete()));
        } else {
            c.ceros(44);
        }
        if self.siete() || self.u.api(47) {
            c.ceros(16);
        }
        self.orden(0, 0xd2, &c).map(drop)
    }

    // --- Calor -------------------------------------------------------------------------

    /// El firmware apagó la radio porque el chip está demasiado caliente.
    pub fn aviso_calor(&mut self, p: &Paq) {
        let grados = i32::from(en16(&p.datos, 0));
        self.apagar_por_calor(grados);
    }

    pub fn aviso_temperatura(&mut self, p: &Paq) {
        let grados = (en32(&p.datos, 0) as i32).max(0);
        self.temperatura = Some(grados);
        // Los que no lo hacen solos dependen de que el equipo los frene.
        if self.nuevo() || self.u.capa(74) {
            return;
        }
        let tope = self.m.calor.0;
        if grados >= tope {
            return self.apagar_por_calor(grados);
        }
        let desde = if tope >= 118 { tope - 6 } else { tope - 5 };
        let freno = usize::try_from(grados - desde).ok().map_or(0, |n| FRENOS[n.min(FRENOS.len() - 1)]).max(self.viejo.freno_min);
        if freno != self.viejo.freno {
            self.viejo.freno = freno;
            self.diario.anotar(format!("el chip está a {} °C: {}", grados, if freno == self.viejo.freno_min { "vuelve a enviar sin freno" } else { "envía más despacio" }));
            if let Err(f) = self.orden(0, 0x7e, Arma::nueva().w(freno)) {
                self.diario.avisar(format!("frenar los envíos por calor: {}", f));
            }
        }
    }

    pub fn apagar_por_calor(&mut self, grados: i32) {
        if self.enfriar != 0 {
            return;
        }
        self.temperatura = Some(grados);
        self.diario.avisar(format!("el chip llegó a {} °C: se apaga para enfriarse y vuelve en 5 s", grados));
        self.enfriar = monotonico().saturating_add(ENFRIAR);
        self.motivo = format!("se apagó por calor ({} °C)", grados);
        if let Err(f) = self.t.parar() {
            self.diario.avisar(format!("parar el chip por calor: {}", f));
        }
        self.olvidar();
    }

    // --- Bluetooth -----------------------------------------------------------------------

    /// El reparto lo hace el firmware; aquí solo cambia por qué antena salen las de
    /// gestión de 2.4 GHz.
    pub fn aviso_bluetooth(&mut self, activo: bool) {
        if self.bluetooth != activo {
            self.bluetooth = activo;
            self.diario.anotar(if activo { "el Bluetooth usa el aire de 2.4 GHz" } else { "el Bluetooth dejó el aire de 2.4 GHz" });
            if self.nuevo() {
                return;
            }
            // Las tasas que lleva este módulo también cambian de antena.
            for k in 0..self.estaciones.len() {
                if let Err(f) = self.rehacer_escala(k) {
                    self.diario.avisar(format!("cambiar las tasas por el Bluetooth: {}", f));
                }
            }
        }
    }

    /// Lo que se sabe del chip en marcha, para `describir`.
    pub fn salud(&self) -> alloc::string::String {
        let grados = self.temperatura.map_or(alloc::string::String::new(), |g| format!(", {} °C", g));
        let familia = if self.m.mac.familia >= Familia::S22000 { "tasas en el firmware" } else { "tasas en el controlador" };
        format!("{}{}", familia, grados)
    }
}
