//! Arrancar el chip. Son dos firmware: el de arranque calibra la radio; el de
//! trabajo se carga después y recibe esa calibración.

use alloc::format;
use alloc::string::String;

use controlador::espera::pausa_ms;
use controlador::Fallo;
use intel_wifi::reg::{
    APMG_DIGITAL_SVR, APMG_EARLY_PWR_OFF_DIS, APMG_PS_CTRL, APMG_SVR_1_32, APMG_SVR_VOLTAGE, GP_DRIVER, HW_IF_CONFIG, IF_MAC_DASH, IF_MAC_SI, IF_MAC_STEP, IF_PHY_DASH, IF_PHY_STEP,
    IF_PHY_TYPE, IF_RADIO_SI,
};
use intel_wifi::transporte::Trato;
use intel_wifi::{Arma, Clase, Transporte, en8, en32};

use crate::chip::{BSS, Chip};
use crate::modelos::{Correccion, Modelo, Serie};

const VIDA_US: u64 = 1_000_000;
const CALIBRAR_US: u64 = 2_000_000;

/// Órdenes.
const REPARTO_RADIO: u8 = 0x5a;
const CALIBRACIONES: u8 = 0x65;
const RESULTADO: u8 = 0x66;
const CALIBRADO: u8 = 0x67;
const DA_RESULTADO: u8 = 0xb0;
const ANTENAS: u8 = 0x98;

/// Lo que calibra el firmware de arranque, lo que repite el de trabajo, y la única
/// que este hace al empezar.
const AL_ARRANCAR: u32 = 0x5f;
const EN_MARCHA: u32 = 0x5df;
const CORRIENTE: u32 = 2;

/// Resultados que arma el módulo con lo de fábrica.
const CRISTAL: u8 = 15;
const TERMOMETRO: u8 = 18;
/// El ajuste del termómetro si la fábrica no lo dice.
const TERMOMETRO_COMUN: u16 = 2700;

/// En GP_DRIVER: la radio tiene I y Q invertidos, su amplificador es de fuera, y
/// qué sabe el de los 6050 y 6150.
const IQ_INVERTIDO: u32 = 0x80;
const AMPLIFICADOR: u32 = 2;
const CALIBRACION_6: u32 = 4;
const UNO_POR_DOS: u32 = 8;

/// Dónde deja el firmware en marcha su error y su registro de sucesos.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rastro {
    pub errores: u32,
    pub sucesos: u32,
    pub largo: u32,
}

/// Cómo se habla con estos firmware. La cola de órdenes cambia con la segunda red.
pub fn trato(pan: bool) -> Trato {
    Trato { cola_ordenes: if pan { 9 } else { 4 }, fifo_ordenes: 7, cabecera_ancha: false, saluda_reinicio: false, activa_planificador: true, pnvm_en_trozos: false }
}

/// Lo que el firmware necesita encontrar en los registros antes de correr.
fn preparar(t: &mut Transporte, m: &Modelo, radio: (u8, u8, u8), calibracion: u16) -> Result<(), Fallo> {
    let revision = t.id.revision;
    let r = t.registros();
    let mut quitar = IF_MAC_DASH | IF_MAC_STEP;
    let mut poner = revision & quitar | IF_RADIO_SI | IF_MAC_SI;
    let (tipo, paso, dash) = radio;
    if tipo <= 3 {
        quitar |= IF_PHY_TYPE | IF_PHY_STEP | IF_PHY_DASH;
        poner |= u32::from(tipo) << 10 & IF_PHY_TYPE | u32::from(paso) << 14 & IF_PHY_STEP | u32::from(dash) << 12 & IF_PHY_DASH;
    }
    r.cambiar32(HW_IF_CONFIG, quitar, poner);
    match m.serie {
        Serie::K2000 | Serie::K105 | Serie::K2030 => r.cambiar32(GP_DRIVER, 0, IQ_INVERTIDO),
        Serie::K6000 if m.amplificador_propio => r.escribir32(GP_DRIVER, AMPLIFICADOR),
        Serie::K6050 => {
            if calibracion >= 6 {
                r.cambiar32(GP_DRIVER, 0, CALIBRACION_6);
            }
            if m.uno_por_dos {
                r.cambiar32(GP_DRIVER, 0, UNO_POR_DOS);
            }
        }
        _ => {}
    }
    t.con_nic(|t| {
        // Que un apagado temprano no reinicie el chip.
        t.cambiar_prph(APMG_PS_CTRL, 0, APMG_EARLY_PWR_OFF_DIS);
        if m.serie == Serie::K1000 {
            t.cambiar_prph(APMG_DIGITAL_SVR, APMG_SVR_VOLTAGE, APMG_SVR_1_32);
        }
    })
}

impl Chip {
    /// Del chip apagado al firmware de trabajo esperando órdenes.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        self.corre = false;
        if !self.u.secciones(Clase::Inicio).is_empty() {
            self.calibrar().map_err(|f| f.en("calibrar la radio"))?;
            self.t.parar()?;
        }
        self.cargar(Clase::Normal)?;
        if self.m.bluetooth() {
            self.configurar_bt()?;
        }
        self.pedir_calibraciones(EN_MARCHA, CORRIENTE, 0, 0)?;
        if self.u.api_mayor > 1 {
            self.orden(ANTENAS, Arma::nueva().w(u32::from(self.antenas_tx)))?;
        }
        self.corre = true;
        let hecho = (|| -> Result<(), Fallo> {
            self.comprometer(BSS, true)?;
            self.pedir_estadisticas(true)?;
            self.fijar_corte()?;
            self.fijar_sueno(true)
        })();
        if hecho.is_err() {
            self.corre = false;
        }
        self.recoger_notas();
        hecho
    }

    /// Carga uno de los dos y le da lo que ya se sabe de la radio.
    fn cargar(&mut self, clase: Clase) -> Result<(), Fallo> {
        let p = if clase == Clase::Inicio { self.u.punteros_inicio } else { self.u.punteros_normal };
        self.rastro = Rastro { errores: p.errores, sucesos: p.sucesos, largo: p.sucesos_largo };
        let (m, fab) = (&self.m, &self.fab);
        self.t.cargar(&self.u, clase, &|t| preparar(t, m, fab.radio, fab.calibracion))?;
        let vida = self.t.esperar_vida(VIDA_US)?;
        let d = &vida.datos;
        if en32(d, 28) != 1 {
            return Err(Fallo::protocolo(format!("el firmware arrancó y dice que no sirve ({:#x})", en32(d, 28))));
        }
        for (en, donde) in [(16, &mut self.rastro.sucesos), (20, &mut self.rastro.errores)] {
            if en32(d, en) != 0 {
                *donde = en32(d, en);
            }
        }
        self.diario.anotar(format!("firmware de {} vivo, {}.{}", if clase == Clase::Inicio { "arranque" } else { "trabajo" }, en8(d, 1), en8(d, 0)));
        // Termina de acomodarse un momento después de avisar.
        pausa_ms(5);
        self.abrir_colas()?;
        // Ningún WiMAX con el que repartir la radio.
        self.orden(REPARTO_RADIO, Arma::nueva().ceros(68))?;
        if self.m.cristal() {
            let c = self.fab.cristal;
            self.guardar_resultado(CRISTAL, Arma::nueva().b(CRISTAL).b(0).b(1).b(1).b(c[0]).b(c[2]).h(0));
        }
        for i in 0..self.resultados.len() {
            let (que, datos) = self.resultados[i].clone();
            self.t.orden(0, DA_RESULTADO, &datos).map_err(|f| f.en(&format!("darle la calibración {}", que)))?;
        }
        Ok(())
    }

    /// Una nueva reemplaza a la anterior de su clase.
    fn guardar_resultado(&mut self, que: u8, a: &Arma) {
        self.resultados.retain(|r| r.0 != que);
        self.resultados.push((que, a.0.clone()));
    }

    fn calibrar(&mut self) -> Result<(), Fallo> {
        self.cargar(Clase::Inicio)?;
        if self.m.bluetooth() {
            self.tramo_bt(true)?;
        }
        self.pedir_calibraciones(AL_ARRANCAR, AL_ARRANCAR, AL_ARRANCAR, 1)?;
        let f = &self.fab;
        let mut a = Arma::nueva();
        a.b(TERMOMETRO).b(0).b(1).b(1);
        match self.m.correccion() {
            Correccion::Ninguna => {}
            Correccion::Simple => {
                a.h(if f.temperatura == 0 { TERMOMETRO_COMUN } else { f.temperatura }).h(0);
                self.guardar_resultado(TERMOMETRO, &a);
            }
            Correccion::ConVoltaje => {
                let (alta, baja) = if f.temperatura == 0 { (TERMOMETRO_COMUN, TERMOMETRO_COMUN) } else { (f.kelvin, f.temperatura) };
                a.h(alta).h(baja).h(f.tension).h(0);
                self.guardar_resultado(TERMOMETRO, &a);
            }
        }
        self.t.esperar_aviso(0, CALIBRADO, CALIBRAR_US)?;
        // Los resultados llegaron antes que el final.
        let mut n = 0;
        while let Some(p) = self.t.recoger() {
            if p.orden == RESULTADO && p.datos.len() >= 4 {
                self.resultados.retain(|r| r.0 != en8(&p.datos, 0));
                self.resultados.push((en8(&p.datos, 0), p.datos));
                n += 1;
            }
        }
        if n == 0 {
            return Err(Fallo::protocolo("el firmware terminó de calibrar sin dar resultados"));
        }
        self.diario.anotar(format!("radio calibrada, {} resultados", n));
        Ok(())
    }

    /// `CALIBRATION_CFG`: cuáles, cuáles ahora mismo, y de cuáles quiere el resultado.
    fn pedir_calibraciones(&mut self, cuales: u32, ahora: u32, resultado: u32, avisa: u32) -> Result<(), Fallo> {
        let mut a = Arma::nueva();
        a.w(cuales).w(ahora).w(resultado).w(0).w(0).ceros(20).w(avisa).ceros(48);
        self.orden(CALIBRACIONES, &a).map(drop)
    }

    pub fn letrero(&self) -> String {
        format!("{} ({})", self.u.nombre, if self.u.version.is_empty() { &self.u.letrero } else { &self.u.version })
    }
}
