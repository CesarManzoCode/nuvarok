//! El receptor CSI-2 de cada puerto y los tres PHY que lo alimentan: el de
//! doble carril (Tiger y Alder Lake), el de Jasper Lake y el DWC de Meteor Lake.

use alloc::format;

use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};

use crate::tablas;

const BASE: usize = 0x22_0000;
const IRQ_CSI: usize = 0x80;
const IRQ_SINCRONIA: usize = 0xa0;
const I_MASCARA: usize = 0x04;
const I_ESTADO: usize = 0x08;
const I_BORRAR: usize = 0x0c;
const I_ENCENDER: usize = 0x10;
const I_NIVEL: usize = 0x14;
const PPI_ENCENDIDO: usize = 0x200;
const PPI_CONFIG: usize = 0x204;
const FE_ENCENDIDO: usize = 0x280;
const FE_MODO: usize = 0x284;
const FE_ENTRADA: usize = 0x288;
const FE_CONTADORES: usize = 0x290;

fn puerto_base(puerto: u8) -> usize {
    BASE + usize::from(puerto) * 0x1000
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phy {
    Doble,
    Jasper,
    Dwc,
}

#[derive(Clone, Copy)]
pub struct Enlace {
    pub puerto: u8,
    pub carriles: u8,
    pub hz: u64,
}

const PUERTOS_MAXIMOS: usize = 8;

pub struct ReceptorCsi {
    pub phy: Phy,
    /// Errores que puede avisar este chip.
    pub mascara: u32,
    /// Dónde da el firmware acceso a cada puerto, desde la base CSI.
    pub acceso_firmware: usize,
    /// Calibración de terminación medida por el PHY DWC.
    calibracion: u32,
    /// Carriles del sensor de cada puerto (0, sin saber): el PHY doble se
    /// configura entero al encenderlo, también para quien empiece después.
    carriles: [u8; PUERTOS_MAXIMOS],
    /// Con qué carriles quedó cada puerto en el PHY doble encendido.
    configurados: [u8; PUERTOS_MAXIMOS],
    /// Puertos que capturan, un bit por cada uno.
    en_uso: u8,
}

/// `a` ns más `b` intervalos de bit, en pasos de 0,125 ns.
fn temporizador(a: i64, b: i64, hz: u64) -> u32 {
    let f = i64::try_from(hz >> 8).unwrap_or(i64::MAX).max(1);
    (8 * a + 8 * b * (500_000_000 >> 8) / f).clamp(0, i64::from(u32::MAX)) as u32
}

impl ReceptorCsi {
    pub fn nuevo(phy: Phy, mascara: u32, acceso_firmware: usize) -> ReceptorCsi {
        ReceptorCsi {
            phy,
            mascara,
            acceso_firmware,
            calibracion: 0,
            carriles: [0; PUERTOS_MAXIMOS],
            configurados: [0; PUERTOS_MAXIMOS],
            en_uso: 0,
        }
    }

    /// Anota el sensor que hay en un puerto.
    pub fn conocer(&mut self, puerto: u8, carriles: u8) {
        if let Some(c) = self.carriles.get_mut(usize::from(puerto)) {
            *c = carriles;
        }
    }

    /// El subsistema se quedó sin energía: ningún PHY sigue configurado.
    pub fn olvidar(&mut self) {
        self.en_uso = 0;
    }

    pub fn encender(&mut self, r: &Registros, e: Enlace, puertos: u8) -> Result<(), Fallo> {
        let b = puerto_base(e.puerto);
        r.escribir32(b, 1);
        espera::pausa_us(100);
        r.escribir32(b, 0);
        for p in 0..usize::from(puertos) {
            r.escribir32(BASE + 0x1_8018 + 4 * p, 1);
            r.escribir32(BASE + self.acceso_firmware + 4 * p, 1);
        }
        let m = self.mascara;
        for d in [I_ESTADO, I_MASCARA, I_BORRAR, I_NIVEL, I_ENCENDER] {
            r.escribir32(b + IRQ_CSI + d, m);
        }
        for (d, v) in [(I_ESTADO, u32::MAX), (I_MASCARA, 0), (I_BORRAR, u32::MAX), (I_NIVEL, 0), (I_ENCENDER, u32::MAX)] {
            r.escribir32(b + IRQ_SINCRONIA + d, v);
        }
        r.escribir32(b + FE_MODO, 0);
        r.escribir32(b + FE_ENTRADA, 0);
        // Contar líneas y cuadros con los números que manda el sensor.
        r.escribir32(b + FE_CONTADORES, 3);
        r.escribir32(b + PPI_CONFIG, u32::from(e.carriles.saturating_sub(1)) << 3);
        r.escribir32(b + PPI_ENCENDIDO, 1);
        r.escribir32(b + FE_ENCENDIDO, 1);
        match self.phy {
            Phy::Doble => self.doble(r, e)?,
            Phy::Jasper => jasper_encender(r, e)?,
            Phy::Dwc => self.dwc_encender(r, e)?,
        }
        self.en_uso |= 1 << (e.puerto % PUERTOS_MAXIMOS as u8);
        Ok(())
    }

    /// El PHY doble sirve a cuatro puertos y configurarlo lo reinicia: solo se
    /// hace con el primero que captura, y para todos los sensores conocidos.
    fn doble(&mut self, r: &Registros, e: Enlace) -> Result<(), Fallo> {
        let grupo = e.puerto / 4;
        let mio = usize::from(e.puerto) % PUERTOS_MAXIMOS;
        if self.en_uso & (0xf << (4 * grupo)) != 0 {
            if self.configurados.get(mio) != Some(&e.carriles) {
                return Err(Fallo::nuevo(
                    Causa::Lleno,
                    format!("el PHY del puerto CSI-2 {} ya está en marcha sin él: cierre la otra cámara", e.puerto),
                ));
            }
            return Ok(());
        }
        let mut puertos = alloc::vec![e];
        for p in 4 * grupo..4 * grupo + 4 {
            let carriles = self.carriles.get(usize::from(p)).copied().unwrap_or(0);
            if p != e.puerto && carriles != 0 {
                puertos.push(Enlace { puerto: p, carriles, hz: e.hz });
            }
        }
        doble_encender(r, grupo, &puertos)?;
        for p in usize::from(4 * grupo)..usize::from(4 * grupo) + 4 {
            if let Some(c) = self.configurados.get_mut(p) {
                *c = puertos.iter().find(|q| usize::from(q.puerto) == p).map_or(0, |q| q.carriles);
            }
        }
        Ok(())
    }

    pub fn apagar(&mut self, r: &Registros, e: Enlace) -> Result<(), Fallo> {
        let b = puerto_base(e.puerto);
        r.escribir32(b + FE_ENCENDIDO, 0);
        r.escribir32(b + PPI_ENCENDIDO, 0);
        r.escribir32(b + IRQ_CSI + I_ENCENDER, 0);
        r.escribir32(b + IRQ_CSI + I_BORRAR, self.mascara);
        r.escribir32(b + IRQ_SINCRONIA + I_ENCENDER, 0);
        r.escribir32(b + IRQ_SINCRONIA + I_BORRAR, u32::MAX);
        self.en_uso &= !(1 << (e.puerto % PUERTOS_MAXIMOS as u8));
        let phy = match self.phy {
            // Se apaga cuando ya no lo usa ningún puerto suyo.
            Phy::Doble if self.en_uso & (0xf << (4 * (e.puerto / 4))) != 0 => Ok(()),
            Phy::Doble => doble_apagar(r, e.puerto / 4),
            Phy::Jasper => Ok(()),
            Phy::Dwc => {
                if e.carriles == 4 {
                    dwc_reiniciar(r, e.puerto | 1);
                    dwc_reiniciar(r, e.puerto & !1);
                } else {
                    dwc_reiniciar(r, e.puerto);
                }
                Ok(())
            }
        };
        r.escribir32(BASE + self.acceso_firmware + 4 * usize::from(e.puerto), 0);
        r.escribir32(BASE + 0x1_8018 + 4 * usize::from(e.puerto), 0);
        phy
    }

    /// Recoge las causas de un puerto; da los errores que hubo.
    pub fn causas(&self, r: &Registros, puerto: u8) -> u32 {
        let b = puerto_base(puerto);
        let errores = r.leer32(b + IRQ_CSI + I_ESTADO) & self.mascara;
        r.escribir32(b + IRQ_CSI + I_BORRAR, errores);
        let sincronia = r.leer32(b + IRQ_SINCRONIA + I_ESTADO);
        r.escribir32(b + IRQ_SINCRONIA + I_BORRAR, sincronia);
        errores
    }

    fn dwc_encender(&mut self, r: &Registros, e: Enlace) -> Result<(), Fallo> {
        let mbps = u32::try_from(e.hz / 500_000).unwrap_or(u32::MAX);
        let puerto = e.puerto;
        if e.carriles == 4 {
            if puerto % 2 != 0 {
                return Err(Fallo::no_soportado("4 carriles en un puerto impar de Meteor Lake"));
            }
            let (a, b) = (puerto, puerto + 1);
            dwc_reiniciar(r, a);
            dwc_reiniciar(r, b);
            dwc_juntar(r, a, b)?;
            self.dwc_configurar(r, a, mbps)?;
            self.dwc_configurar(r, b, mbps)?;
            self.dwc_arrancar(r, a)?;
            return self.dwc_arrancar(r, b);
        }
        dwc_reiniciar(r, puerto);
        self.dwc_configurar(r, puerto, mbps)?;
        self.dwc_arrancar(r, puerto)
    }

    fn dwc_configurar(&self, r: &Registros, phy: u8, mbps: u32) -> Result<(), Fallo> {
        // El rango que cubre la velocidad: primero el de oscilador más alto y,
        // entre iguales, el de nominal más cercano.
        let rango = tablas::RANGOS
            .iter()
            .filter(|(_, minimo, maximo, _, _)| mbps >= u32::from(*minimo) && mbps <= u32::from(*maximo))
            .min_by_key(|(_, _, _, nominal, oscilador)| (u16::MAX - oscilador, mbps.abs_diff(u32::from(*nominal))))
            .ok_or_else(|| Fallo::no_soportado(&format!("un enlace CSI-2 de {mbps} Mbit/s")))?;
        let (codigo, _, _, _, oscilador) = *rango;
        cambiar_campo(r, dwc(phy) + D_FRECUENCIA, u32::from(codigo), 0, 7);
        if self.calibracion != 0 {
            ifc_campo(r, phy, 0x20a, 1, 0, 1)?;
            ifc_campo(r, phy, 0x209, 3, 0, 2)?;
            ifc_campo(r, phy, 0x209, self.calibracion, 4, 4)?;
        }
        ifc_campo(r, phy, 0xe4, 1, 0, 1)?;
        ifc_campo(r, phy, 0xe2, u32::from(oscilador & 0xff), 0, 8)?;
        ifc_campo(r, phy, 0xe3, u32::from(oscilador >> 8), 0, 4)?;
        if mbps < 1500 {
            ifc_campo(r, phy, 0x8, 1, 5, 1)?;
        }
        let reloj = crate::contrafuerte::referencia(r).saturating_sub(170) * 4 / 10;
        cambiar_campo(r, dwc(phy) + D_RELOJ_CONFIG, reloj, 0, 8);
        cambiar_campo(r, dwc(phy) + D_PRUEBA2, 1, 4, 1);
        cambiar_campo(r, dwc(phy) + D_PRUEBA2, 1, 8, 1);
        Ok(())
    }

    fn dwc_arrancar(&mut self, r: &Registros, phy: u8) -> Result<(), Fallo> {
        r.escribir32(dwc(phy) + D_REINICIO, 1);
        espera::pausa_us(10);
        r.escribir32(dwc(phy) + D_APAGADO, 1);
        // Estados 7 (en reposo) u 8 (bajo consumo).
        espera::exigir("que el PHY CSI-2 arranque", 1_000_000, || matches!(ifc_leer(r, phy, 0x1e).map(|v| v & 0xf), Ok(7 | 8)))?;
        cambiar_campo(r, dwc(phy) + D_PRUEBA2, 0, 4, 1);
        cambiar_campo(r, dwc(phy) + D_PRUEBA2, 0, 8, 1);
        // Solo el PHY E mide la terminación.
        if phy == 4 && self.calibracion == 0 {
            espera::pausa_us(100);
            if ifc_leer(r, phy, 0x221)? >> 7 & 1 != 0 {
                self.calibracion = ifc_leer(r, phy, 0x220)? >> 2 & 0xf;
            }
        }
        Ok(())
    }
}

// PHY de doble carril: uno por cada cuatro puertos.
const DOBLE_CONTROL: usize = BASE + 0x1_8008;
const DOBLE_ESTADO: usize = BASE + 0x1_800c;

/// La configuración de un puerto dentro de su PHY.
fn doble_puerto(e: Enlace) -> Result<&'static [(u16, u32)], Fallo> {
    // Los puertos 0 y 1 de cada PHY van cruzados.
    let interno = match e.puerto % 4 {
        0 => 1,
        1 => 0,
        p => usize::from(p),
    };
    let ancho = match e.carriles {
        1 => 0,
        2 => 1,
        4 if interno == 0 || interno == 2 => 2,
        c => return Err(Fallo::no_soportado(&format!("{c} carriles en el puerto CSI-2 {}", e.puerto))),
    };
    Ok(tablas::PUERTOS.get(ancho).and_then(|a| a.get(interno)).copied().unwrap_or(&[]))
}

/// Enciende el PHY `grupo` para estos puertos; el primero es el que va a capturar.
fn doble_encender(r: &Registros, grupo: u8, puertos: &[Enlace]) -> Result<(), Fallo> {
    let n = usize::from(grupo);
    let mut configuraciones = alloc::vec::Vec::with_capacity(puertos.len());
    for (i, e) in puertos.iter().enumerate() {
        match doble_puerto(*e) {
            Ok(c) => configuraciones.push(c),
            Err(f) if i == 0 => return Err(f),
            // Ese otro sensor no puede funcionar en ese puerto de ningún modo.
            Err(_) => {}
        }
    }
    let control = DOBLE_CONTROL + 8 * n;
    let estado = DOBLE_ESTADO + 8 * n;
    r.cambiar32(control, 0, 1);
    espera::exigir("la energía del PHY CSI-2", 200_000, || r.leer32(estado) & 1 != 0)?;
    r.cambiar32(control, 1 << 4, 0);
    let phy = 0x1_0000 + n * 0x4000;
    for (registro, valor) in tablas::COMUNES.iter().chain(configuraciones.into_iter().flatten()) {
        r.escribir32(phy + usize::from(*registro), *valor);
    }
    r.cambiar32(control, 0, 1 << 4);
    espera::exigir("que el PHY CSI-2 quede listo", 200_000, || r.leer32(estado) & (1 << 4) != 0)
}

fn doble_apagar(r: &Registros, n: u8) -> Result<(), Fallo> {
    r.escribir32(DOBLE_CONTROL + 8 * usize::from(n), 0);
    espera::exigir("apagar el PHY CSI-2", 200_000, || r.leer32(DOBLE_ESTADO + 8 * usize::from(n)) & 1 == 0)
}

// PHY de Jasper Lake.
const J_BASE: usize = 0x1_0000;

fn jasper_encender(r: &Registros, e: Enlace) -> Result<(), Fallo> {
    let puerto = usize::from(e.puerto);
    // Configuración de la pareja de puertos según los carriles.
    let config = match e.carriles {
        1 => 0x16,
        2 => 0x18,
        4 => 0x10,
        c => return Err(Fallo::no_soportado(&format!("{c} carriles en el puerto CSI-2 {puerto}"))),
    };
    for i in 0..4 {
        let banda = J_BASE + 0x100 * i;
        r.cambiar32(banda + 0x100, 0, 13 << 1);
        r.cambiar32(banda + 0x110, 0, 1 << 31);
        r.cambiar32(banda + 0x148, 0, 1 << 25 | 1 << 26);
        r.cambiar32(banda + 0x100, 0, 1);
    }
    // Banda analógica de cada combinación de puerto y carriles.
    let bandas: &[(u8, u8, usize, u32)] = &[
        (0, 1, 0, 0x15),
        (0, 2, 0, 0x15),
        (0, 4, 0, 0x15),
        (0, 4, 1, 0x22),
        (2, 1, 2, 0x15),
        (2, 2, 2, 0x15),
        (2, 4, 2, 0x15),
        (2, 4, 3, 0x22),
    ];
    for (p, c, banda, valor) in bandas {
        if *p == e.puerto && *c == e.carriles {
            r.cambiar32(J_BASE + 0x174 + 0x100 * banda, 0, *valor);
        }
    }
    // Incremento del temporizador D-PHY.
    r.escribir32(0x23_8040, 0x28);
    let sip = puerto / 2;
    let base = if puerto % 2 == 0 { 0x23_805c } else { 0x23_8088 } + sip * 0x48;
    r.escribir32(base + 4, temporizador(0, 0, e.hz));
    r.escribir32(base + 8, temporizador(95, -8, e.hz));
    for carril in 0..usize::from(e.carriles) {
        r.escribir32(base + 0xc + 8 * carril, temporizador(0, 0, e.hz));
        r.escribir32(base + 0x10 + 8 * carril, temporizador(85, -2, e.hz));
    }
    r.escribir32(0x23_8050 + 4 * sip, config);
    for control in [0x23_805c, 0x23_8088, 0x23_80a4, 0x23_80d0] {
        r.cambiar32(control, 0, 1);
    }
    Ok(())
}

// PHY DWC: uno por puerto.
const D_REINICIO: usize = 0x00;
const D_APAGADO: usize = 0x04;
const D_FRECUENCIA: usize = 0x08;
const D_RELOJ_CONFIG: usize = 0x0c;
const D_MODO_ACCESO: usize = 0x10;
const D_PEDIDO: usize = 0x14;
const D_RESPUESTA: usize = 0x18;
const D_PRUEBA2: usize = 0x30;

fn dwc(phy: u8) -> usize {
    0x23_8038 + 0x34 * usize::from(phy)
}

fn cambiar_campo(r: &Registros, d: usize, valor: u32, desde: u32, ancho: u32) {
    let m = (1u32 << ancho) - 1;
    r.cambiar32(d, m << desde, (valor & m) << desde);
}

fn dwc_reiniciar(r: &Registros, phy: u8) {
    r.escribir32(dwc(phy) + D_APAGADO, 0);
    r.escribir32(dwc(phy) + D_REINICIO, 0);
    r.escribir32(dwc(phy) + D_MODO_ACCESO, 0);
    r.escribir32(dwc(phy) + D_PEDIDO, 2);
}

/// Pedido a los registros internos del PHY: orden, dirección y dato.
fn ifc_pedir(r: &Registros, phy: u8, orden: u32, direccion: u32, dato: u32) -> Result<u32, Fallo> {
    r.escribir32(dwc(phy) + D_PEDIDO, (dato & 0xff) << 16 | (direccion & 0xfff) << 4 | orden);
    let listo = dwc(phy) + D_RESPUESTA;
    espera::exigir("un registro del PHY CSI-2", 100_000, || r.leer32(listo) & 1 == 0)?;
    Ok(r.leer32(listo) >> 8 & 0xff)
}

fn ifc_leer(r: &Registros, phy: u8, direccion: u32) -> Result<u32, Fallo> {
    ifc_pedir(r, phy, 0, direccion, 0)
}

fn ifc_campo(r: &Registros, phy: u8, direccion: u32, valor: u32, desde: u32, ancho: u32) -> Result<(), Fallo> {
    let m = (1u32 << ancho) - 1;
    let v = ifc_leer(r, phy, direccion)? & !(m << desde) | (valor & m) << desde;
    ifc_pedir(r, phy, 1, direccion, v).map(drop)
}

/// Une dos PHY para un sensor de cuatro carriles: `a` manda el reloj.
fn dwc_juntar(r: &Registros, a: u8, b: u8) -> Result<(), Fallo> {
    let pasos: [(u8, u32, u32, u32, u32); 15] = [
        (a, 0x133, 1, 0, 1),
        (b, 0x133, 0, 0, 1),
        (a, 0x307, 1, 2, 1),
        (b, 0x307, 0, 2, 1),
        (a, 0x508, 1, 5, 1),
        (b, 0x508, 1, 5, 1),
        (a, 0x708, 1, 5, 1),
        (b, 0x708, 1, 5, 1),
        (a, 0x308, 0, 3, 1),
        (b, 0x308, 1, 3, 1),
        (b, 0xe0, 3, 0, 2),
        (b, 0xe1, 1, 1, 1),
        (b, 0x307, 1, 3, 1),
        (b, 0x304, 1, 7, 1),
        (b, 0x305, 0xa, 0, 5),
    ];
    for (phy, direccion, valor, desde, ancho) in pasos {
        ifc_campo(r, phy, direccion, valor, desde, ancho)?;
    }
    Ok(())
}
