//! La convivencia con el Bluetooth del mismo chip (1030, 130, 6230, 6235, 2230 y
//! 135): el firmware reparte el aire de 2.4 GHz con lo que se le dice aquí, y
//! avisa qué está haciendo el Bluetooth.

use alloc::format;

use controlador::Fallo;
use controlador::familias::wifi::Banda;
use intel_wifi::{Arma, Paq, en8};

use crate::chip::{BSS, Chip, PAN};
use crate::modelos::Serie;

const CONFIGURA: u8 = 0x9b;
const PRIORIDADES: u8 = 0xcc;
const TRAMO: u8 = 0xcd;
/// El firmware calibra: que el Bluetooth no transmita.
const CALIBRAR: u8 = 2;

/// Tres hilos entre los dos, callando los canales que usa el wifi y sin
/// sincronizar los `PS-Poll`.
const FORMA: u8 = 2 << 3 | 1 | 1 << 7;
/// Quién gana en cada combinación de lo que hace cada uno.
const REPARTO: [u32; 12] = [
    0xaaaa_aaaa, 0xaaaa_aaaa, 0xaeaa_aaaa, 0xaaaa_aaaa, 0xcc00_ff28, 0x0000_aaaa, 0xcc00_aaaa, 0x0000_aaaa, 0xc000_4000, 0x0000_4000, 0xf000_5000, 0xf000_5000,
];

/// Qué cambia de lo configurado.
mod cambia {
    pub const FORMA: u16 = 1 << 0;
    pub const ACUSES: u16 = 1 << 4 | 1 << 5;
    pub const POTENCIA: u16 = 1 << 6;
    pub const TODO: u16 = 0xff;
}

/// Con qué está transmitiendo el Bluetooth.
mod uso {
    pub const VOZ: u8 = 1 << 0;
    pub const DORMITA: u8 = 1 << 1;
    pub const MUSICA: u8 = 1 << 2;
    pub const DATOS: u8 = 1 << 3 | 1 << 5;
}

/// La señal del punto con la que se puede hablar más bajo sin perderlo, y con la
/// que se vuelve atrás.
const CERCA: i8 = -62;
const LEJOS: i8 = -65;

/// Qué acuses del wifi puede tapar el Bluetooth.
const ACUSES: u32 = 0xffff_0000;
const ACUSES_CON_VOZ: u32 = 0xffff_ffff;
const ACUSES_BAJITO: u32 = 0;

#[derive(Clone, Copy, Debug)]
pub struct Bluetooth {
    activo: bool,
    /// De 0 (nada) a 3 (sin parar).
    carga: u8,
    uso: u8,
    /// Se transmite más bajo para que los dos hablen a la vez.
    bajito: bool,
    acuses: u32,
    /// Veces que una trama esperó por él.
    pub esperas: u64,
}

impl Default for Bluetooth {
    fn default() -> Bluetooth {
        Bluetooth { activo: false, carga: 0, uso: 0, bajito: false, acuses: ACUSES, esperas: 0 }
    }
}

impl Bluetooth {
    pub fn olvidar(&mut self) {
        *self = Bluetooth { esperas: self.esperas, ..Bluetooth::default() };
    }

    /// Usa tanto el aire que se queda con una antena.
    pub fn cargado(&self) -> bool {
        self.carga >= 2
    }

    pub fn contar_espera(&mut self, n: u8) {
        self.esperas = self.esperas.wrapping_add(u64::from(n));
    }

    pub fn texto(&self) -> &'static str {
        match (self.activo, self.carga) {
            (false, _) => "callado",
            (_, 0) => "conectado",
            (_, 1) => "con poco uso",
            _ => "ocupando una antena",
        }
    }
}

impl Chip {
    /// Lo que hay que decirle al arrancar.
    pub fn configurar_bt(&mut self) -> Result<(), Fallo> {
        self.mandar_bt(cambia::TODO)?;
        // Qué hace ganar cada suceso de los dos.
        self.orden(PRIORIDADES, Arma::nueva().bytes(&[6, 7, 2, 3, 4, 5, 6, 8, 10]).ceros(7))?;
        self.tramo_bt(true)?;
        self.tramo_bt(false)
    }

    /// Abre o cierra el tramo en que el Bluetooth calla para calibrar.
    pub fn tramo_bt(&mut self, abre: bool) -> Result<(), Fallo> {
        self.orden(TRAMO, Arma::nueva().b(u8::from(abre)).b(CALIBRAR).h(0)).map(drop)
    }

    fn mandar_bt(&mut self, que: u16) -> Result<(), Fallo> {
        let b = self.bt;
        let mut a = Arma::nueva();
        a.b(FORMA).b(0).b(5).b(1).w(b.acuses).w(b.acuses).b(2).b(0xc).h(0);
        for r in REPARTO {
            a.w(r);
        }
        a.b(u8::from(b.bajito)).b(0).h(que);
        if self.m.serie == Serie::K2030 {
            a.w(0xf0f0_f0f0).b(0).b(0).h(0);
        } else {
            a.b(0xf0).b(0).h(0);
        }
        self.orden(CONFIGURA, &a).map_err(|f| f.en("repartir el aire con el Bluetooth"))?;
        Ok(())
    }

    /// `BT_COEX_PROFILE`: el Bluetooth cambió de actividad.
    pub fn aviso_bluetooth(&mut self, p: &Paq) {
        if !self.m.bluetooth() || p.datos.len() < 12 {
            return;
        }
        let d = &p.datos;
        let (activo, carga) = (en8(d, 8) != 0, en8(d, 9));
        let antes = (self.bt.activo, self.bt.cargado());
        self.bt.uso = en8(d, 3);
        self.bt.activo = activo;
        self.bt.carga = if activo { carga } else { 0 };
        let hecho = self.mirar_potencia_bt().and_then(|()| {
            if (activo, self.bt.cargado()) == antes {
                return Ok(());
            }
            self.diario.anotar(format!("el Bluetooth está {}", self.bt.texto()));
            // Con una búsqueda en marcha se rehace al terminar.
            if self.busca.is_some() { Ok(()) } else { self.rehacer_antenas() }
        });
        if let Err(f) = hecho {
            self.diario.avisar(format!("acomodarse al Bluetooth: {}", f));
        }
    }

    /// Las antenas que se reciben y las tasas dependen del Bluetooth y del calor.
    pub fn rehacer_antenas(&mut self) -> Result<(), Fallo> {
        for r in 0..self.hay_redes() {
            if self.redes[r].i.is_some() {
                self.comprometer(r, false)?;
            }
        }
        self.rehacer_escalas()
    }

    /// Cerca del punto se puede transmitir más bajo, y así los dos hablan a la vez.
    pub fn mirar_potencia_bt(&mut self) -> Result<(), Fallo> {
        if !self.m.bluetooth() {
            return Ok(());
        }
        let u = self.bt.uso;
        let senal = self.redes[BSS].senal;
        let g2 = self.canal_de(BSS).is_some_and(|c| c.banda == Banda::G2);
        let estorba = u & (uso::VOZ | uso::DORMITA | uso::MUSICA) != 0 || u & uso::DATOS == 0 || self.redes[PAN].i.is_some();
        let mut que = 0;
        let bajito = if !self.redes[BSS].asociada() || senal == 0 || !g2 {
            false
        } else if self.bt.bajito {
            senal >= LEJOS && !estorba
        } else {
            senal > CERCA && !estorba
        };
        if bajito != self.bt.bajito {
            self.bt.bajito = bajito;
            que |= cambia::POTENCIA;
        }
        let acuses = match (bajito, u & uso::VOZ != 0) {
            (true, _) => ACUSES_BAJITO,
            (_, true) => ACUSES_CON_VOZ,
            _ => ACUSES,
        };
        if acuses != self.bt.acuses {
            self.bt.acuses = acuses;
            que |= cambia::ACUSES;
        }
        if que == 0 { Ok(()) } else { self.mandar_bt(que | cambia::FORMA) }
    }
}
