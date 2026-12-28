//! Los conectores: si hay algo enchufado, y la conversación con el monitor por
//! sus dos caminos, I2C (HDMI y DVI) y AUX (DisplayPort).

use alloc::vec::Vec;

use super::registros::*;
use super::{doce, uno};
use crate::atom::TipoConector;
use crate::interfaz::R;

/// Dirección I2C del EDID, de su puntero de segmento y de los registros de
/// control de HDMI 2.0 (SCDC), ya corridas un bit.
const EDID: u8 = 0xa0;
const SEGMENTO: u8 = 0x60;
const SCDC: u8 = 0xa8;
/// Un adaptador pasivo de DP a HDMI se identifica en esta dirección.
const ADAPTADOR: u8 = 0x80;

#[derive(Clone, Copy, Debug)]
pub struct Conexion {
    pub tipo: TipoConector,
    /// Número de objeto del conector y del codificador en el BIOS de video.
    pub objeto: u8,
    pub codificador: u8,
    /// Transmisor físico: 0 = A.
    pub fisico: usize,
    /// Par de datos del monitor, desde 0, si tiene.
    pub linea: Option<usize>,
    /// Pin de presencia, desde 0, si tiene.
    pub presencia: Option<usize>,
    /// El transmisor aguanta 6 Gb/s por carril en HDMI.
    pub hdmi_6g: bool,
    /// Velocidad máxima de DP, en múltiplos de 270 MHz.
    pub dp_maxima: u8,
    /// Las velocidades de 128b/132b que da el transmisor, con los bits con que
    /// las dice un monitor: 1 son 10 Gb/s, 2 son 20 y 4 son 13,5.
    pub altas: u8,
    /// La velocidad de enlace HDMI 2.1 más alta que da; 0, ninguna.
    pub frl: u8,
}

impl Conexion {
    pub fn es_dp(&self) -> bool {
        matches!(self.tipo, TipoConector::DisplayPort | TipoConector::Edp | TipoConector::UsbC)
    }

    fn par(&self) -> R<usize> {
        self.linea.ok_or_else(|| falla!("el conector {:?} no tiene línea de datos con el monitor", self.tipo))
    }

    pub fn es_panel(&self) -> bool {
        self.tipo == TipoConector::Edp
    }

    /// Hay algo enchufado. Un panel está siempre, aunque sin energía no conteste.
    pub fn presente(&self, p: Puerto) -> bool {
        self.es_panel() || self.responde(p)
    }

    /// El pin de presencia está arriba; sin pin se supone que sí.
    pub fn responde(&self, p: Puerto) -> bool {
        let Some(i) = self.presencia else { return true };
        let control = inst(HPD_CONTROL, PASO_HPD, i);
        if p.l(control) & 1 << 28 == 0 {
            p.c(control, 1 << 28, 1 << 28);
            p.pausa(20_000);
        }
        p.l(inst(HPD_ESTADO, PASO_HPD, i)) & HPD_PRESENTE != 0
    }

    /// Pide (o deja de pedir) que la gráfica avise cuando algo se enchufa, se
    /// quita o llama.
    pub fn avisar(&self, p: Puerto, si: bool) {
        let Some(i) = self.presencia else { return };
        let r = inst(HPD_AVISO, PASO_HPD, i);
        if !si {
            p.c(r, 1 << 16 | 1 << 24, 0);
            return;
        }
        // Enciende el pin, si no lo estaba.
        self.responde(p);
        self.esperar_lo_contrario(p, i);
        p.c(r, 1 << 16 | 1 << 24, 1 << 16 | 1 << 24);
    }

    /// Da por recibidos los avisos y deja puesto el del cambio contrario.
    fn esperar_lo_contrario(&self, p: Puerto, i: usize) {
        let hay = p.l(inst(HPD_ESTADO, PASO_HPD, i)) & 1 << 4 != 0;
        p.c(inst(HPD_AVISO, PASO_HPD, i), 1 | 1 << 8 | 1 << 20, 1 | u32::from(!hay) << 8 | 1 << 20);
    }

    /// Si avisó de que cambió la presencia, y si el monitor llamó.
    pub fn atender(&self, p: Puerto) -> (bool, bool) {
        let Some(i) = self.presencia else { return (false, false) };
        let v = p.l(inst(HPD_ESTADO, PASO_HPD, i));
        let (cambio, llamada) = (v & 1 != 0, v & 1 << 8 != 0);
        if cambio || llamada {
            self.esperar_lo_contrario(p, i);
        }
        (cambio, llamada)
    }

    /// Pone los pines del par a hablar I2C o AUX.
    fn pines(&self, p: Puerto, i2c: bool) -> R<usize> {
        let n = self.par()?;
        let pata = inst(PATA_DDC, PASO_PATA_DDC, n);
        let modo_i2c = 1 << (12 + n);
        if !i2c {
            p.c(pata, 1 << 16, 1 << 16);
            p.c(PATA_AUX_MODO, modo_i2c, 0);
            return Ok(n);
        }
        if self.es_dp() {
            // Con las resistencias a tierra puestas se nota si hay un adaptador.
            let bajar = 1 << 4 | 1 << 12;
            if p.l(pata) & bajar != bajar {
                p.c(pata, bajar, bajar);
                p.pausa(3_000);
            }
        }
        if p.l(pata) & 1 << 16 != 0 {
            p.pausa(2_000);
            p.c(pata, 1 << 16, 0);
        }
        p.c(PATA_AUX_MODO, modo_i2c, modo_i2c);
        p.c(PATA_AUX_RX, 3 << (10 + 2 * n), 1 << (10 + 2 * n));
        Ok(n)
    }

    /// Hasta 3 escrituras seguidas de una lectura opcional, por I2C, en una
    /// sola transacción (sin soltar el bus entre medio).
    pub fn i2c(&self, p: Puerto, escrituras: &[(u8, &[u8])], lectura: Option<(u8, &mut [u8])>) -> R<()> {
        let n = self.pines(p, true)?;
        p.c(I2C_CONTROL, 1 << 1, 0);
        let linea = inst(I2C_LINEA, PASO_I2C_LINEA, n);
        p.c(linea, 1 << 7, 1 << 7);
        if p.l(I2C_ARBITRO) >> 2 & 3 != 1 {
            p.c(I2C_ARBITRO, 1 << 20, 1 << 20);
            p.espera("tomar el motor de I2C", I2C_ARBITRO, 3 << 2, 1 << 2, 50_000)?;
        }
        let r = self.i2c_tomado(p, n, linea, escrituras, lectura);
        p.c(I2C_CONTROL, 1 << 3, 1 << 3);
        p.c(linea, 1 << 6 | 1 << 7, 0);
        p.c(I2C_ARBITRO, 1 << 21, 1 << 21);
        r
    }

    fn i2c_tomado(&self, p: Puerto, n: usize, linea: u32, escrituras: &[(u8, &[u8])], lectura: Option<(u8, &mut [u8])>) -> R<()> {
        // 50 kHz: lo aguantan todos los monitores y los cables largos.
        const VELOCIDAD_KHZ: u32 = 50;
        let base = p.lr(BASE_MICROSEGUNDO);
        let (us, cristal) = (base & 0x7f, base >> 8 & 0x7f);
        let referencia = if us == 0 { 96_000 } else { us * 1000 };
        let divisor = referencia / cristal.max(if us == 0 { 2 } else { 1 }) / VELOCIDAD_KHZ;
        p.c(inst(I2C_VELOCIDAD, PASO_I2C_LINEA, n), 0xffff_0303, divisor << 16 | 2 | 1 << 8);
        let cuantas = escrituras.len() + usize::from(lectura.is_some());
        p.c(I2C_CONTROL, 1 | 1 << 2 | 1 << 3 | 7 << 8 | 3 << 20, 1 << 3 | (n as u32) << 8);
        p.c(linea, 0xff << 24 | 1 << 2 | 1 << 6, 0xff << 24 | 1 << 2 | 1 << 6);
        p.c(I2C_ARBITRO, 1 << 4, 0);

        // Las transacciones se arman en una memoria que se llena en orden.
        let mut puestos = 0u32;
        let mut dato = |b: u8| {
            let indice = if puestos == 0 { 1 << 31 } else { 0 };
            p.e(I2C_DATO, u32::from(b) << 8 | indice);
            puestos += 1;
        };
        let mut t = 0u32;
        let mut transaccion = |lee: bool, largo: usize| {
            let ultima = t as usize + 1 == cuantas;
            p.e(I2C_TRANSACCION + t, u32::from(lee) | 1 << 8 | 1 << 12 | u32::from(ultima) << 13 | (largo as u32) << 16);
            t += 1;
        };
        for (dir, bytes) in escrituras {
            transaccion(false, bytes.len());
            dato(*dir);
            bytes.iter().for_each(|b| dato(*b));
        }
        if let Some((dir, bytes)) = &lectura {
            transaccion(true, bytes.len());
            dato(*dir | 1);
        }
        p.c(I2C_CONTROL, 3 << 20, (cuantas as u32 - 1) << 20);
        p.c(I2C_CONTROL, 1 | 1 << 3, 1);
        let bytes_total = puestos as u64 + lectura.as_ref().map_or(0, |l| l.1.len() as u64);
        // Diez bits por byte, con el doble de margen para monitores que estiran el reloj.
        let plazo = 20_000 + bytes_total * 20_000 / u64::from(VELOCIDAD_KHZ);
        // Terminó, abortó, venció, interrumpido o el monitor no contestó.
        const FIN: u32 = 1 << 2 | 1 << 4 | 1 << 5 | 1 << 6 | 1 << 7 | 1 << 8;
        let mut pasado = 0;
        let estado = loop {
            let v = p.l(I2C_ESTADO);
            if v & FIN != 0 && v & 3 != 1 || pasado >= plazo {
                break v;
            }
            p.pausa(20);
            pasado += 20;
        };
        if estado & FIN != 1 << 2 {
            let causa = if estado & 1 << 8 != 0 { "el monitor no contesta en esa dirección" } else { "la transferencia no terminó bien" };
            return Err(falla!(
                "I2C del conector {:?} (línea {}), dirección {:#x}: {}; estado {:#x} tras {} us",
                self.tipo, n + 1, escrituras.first().map_or(0, |e| e.0), causa, estado, pasado
            ));
        }
        if let Some((_, bytes)) = lectura {
            p.e(I2C_DATO, 1 | puestos << 16 | 1 << 31);
            bytes.iter_mut().for_each(|b| *b = (p.l(I2C_DATO) >> 8) as u8);
        }
        Ok(())
    }

    /// Una transacción AUX. `orden`: 8 escribir y 9 leer registros del
    /// monitor; 0/1 (y 4/5 sin soltar) I2C por AUX. Reintenta lo que la norma
    /// manda reintentar; devuelve lo leído.
    fn aux(&self, p: Puerto, orden: u8, dir: u32, escribe: &[u8], leer: usize) -> R<Vec<u8>> {
        let mut ultimo = falla!("AUX sin intentos");
        // La norma pide al menos 7 intentos ante espera o silencio.
        let n = self.pines(p, false)?;
        for _ in 0..16 {
            Self::tomar_aux(p, n)?;
            let r = Self::aux_una(p, n, orden, dir, escribe, leer);
            p.c(inst(AUX_ARBITRO, PASO_AUX, n), 1 << 17, 1 << 17);
            match r {
                Ok((0, bytes)) => return Ok(bytes),
                // 1 y 4: el monitor dice que no.
                Ok((codigo @ (1 | 4), _)) => {
                    return Err(falla!("AUX {}: el monitor rechazó la orden {} en {:#x} (respuesta {})", n + 1, orden, dir, codigo));
                }
                Ok((codigo, _)) => ultimo = falla!("AUX {}: el monitor pide esperar (respuesta {}) en {:#x}", n + 1, codigo, dir),
                Err(f) => ultimo = f,
            }
            p.pausa(500);
        }
        Err(ultimo)
    }

    /// Despierta el canal AUX `n`, si dormía, y lo toma.
    fn tomar_aux(p: Puerto, n: usize) -> R<()> {
        let a = |r| inst(r, PASO_AUX, n);
        if p.l(a(AUX_CONTROL)) & 1 == 0 {
            p.c(a(AUX_CONTROL), 1 | 1 << 4, 1 | 1 << 4);
            p.espera("reiniciar AUX", a(AUX_CONTROL), 1 << 5, 1 << 5, 1_000)?;
            p.c(a(AUX_CONTROL), 1 << 4, 0);
            p.espera("reiniciar AUX", a(AUX_CONTROL), 1 << 5, 0, 1_000)?;
            if uno::es(p) || doce::es(p) {
                // Sus tiempos los deja el BIOS de video; solo la ventana de
                // recepción, que ahí es la más ancha con 0.
                p.c(a(AUX_RX), 7 << 8, 0);
            } else {
                p.e(a(AUX_TX), 0x21c7a);
                p.e(a(AUX_RX), 0x103d_1110);
            }
        }
        let arbitro = a(AUX_ARBITRO);
        p.c(arbitro, 1 << 16, 1 << 16);
        p.espera("tomar el canal AUX", arbitro, 3 << 2, 1 << 2, 10_000).map(drop)
    }

    /// Una transacción sin reintentar: la respuesta de 4 bits y lo leído.
    pub fn aux_sola(&self, p: Puerto, orden: u8, dir: u32, escribe: &[u8], leer: usize) -> R<(u8, Vec<u8>)> {
        let n = self.pines(p, false)?;
        Self::tomar_aux(p, n)?;
        let r = Self::aux_una(p, n, orden, dir, escribe, leer);
        p.c(inst(AUX_ARBITRO, PASO_AUX, n), 1 << 17, 1 << 17);
        r
    }

    /// Cuántos pares le tocan a DisplayPort en un USB-C, o por qué ninguno.
    pub fn pares_usb_c(&self, p: Puerto) -> R<u8> {
        // Desde la 3.1.2 solo lo sabe el firmware de la pantalla: si el monitor
        // contesta por AUX hay modo alterno, y los pares los dice el entrenamiento.
        // En la 1.0 y en DCE 12 tampoco se ve desde aquí.
        if self.tipo != TipoConector::UsbC || p.g.desde((3, 1, 2)) || uno::es(p) || doce::es(p) {
            return Ok(4);
        }
        let v = p.l(inst(FISICO_CONTROL6, PASO_FISICO, self.fisico));
        if v & FISICO_USBC_SIN_DP != 0 {
            return Err(falla!("el puerto USB-C no está en modo DisplayPort: {:#x}", v));
        }
        Ok(if v & FISICO_USBC_CUATRO != 0 { 4 } else { 2 })
    }

    fn aux_una(p: Puerto, n: usize, orden: u8, dir: u32, escribe: &[u8], leer: usize) -> R<(u8, Vec<u8>)> {
        let a = |r| inst(r, PASO_AUX, n);
        p.c(a(AUX_INTERRUPCION), 1 << 1, 1 << 1);
        p.espera("limpiar AUX", a(AUX_ESTADO), 1, 0, 10_000)?;
        let largo = escribe.len().max(leer);
        let bytes = if largo > 0 { 4 } else { 3 } + escribe.len() as u32;
        p.c(a(AUX_ORDEN), 0xf << 4 | 0x1f << 16, bytes << 16);
        // El primero fija la posición 0; los demás avanzan solos.
        p.e(a(AUX_DATO), 1 << 31 | u32::from(orden << 4 | (dir >> 16) as u8 & 0xf) << 8);
        p.e(a(AUX_DATO), (dir >> 8 & 0xff) << 8);
        p.e(a(AUX_DATO), (dir & 0xff) << 8);
        if largo > 0 {
            p.e(a(AUX_DATO), (largo as u32 - 1) << 8);
        }
        for b in escribe {
            p.e(a(AUX_DATO), u32::from(*b) << 8);
        }
        p.c(a(AUX_ORDEN), 1, 1);
        let v = p.espera("respuesta de AUX", a(AUX_ESTADO), 1, 1, 10_000)?;
        // Desconectado, vencido, o la respuesta llegó rota.
        let malos = 1 << 7 | 1 << 9 | 1 << 14 | 1 << 20 | 1 << 22 | 1 << 23;
        let recibidos = (v >> 24 & 0x1f) as usize;
        if v & malos != 0 || recibidos == 0 {
            return Err(falla!("AUX {}: sin respuesta válida a la orden {} en {:#x}: estado {:#x}", n + 1, orden, dir, v));
        }
        p.e(a(AUX_DATO), 1 << 31 | 1);
        let codigo = (p.l(a(AUX_DATO)) >> 12 & 0xf) as u8;
        let datos = (1..recibidos.min(leer + 1)).map(|_| (p.l(a(AUX_DATO)) >> 8) as u8).collect();
        Ok((codigo, datos))
    }

    /// Lee registros de un monitor DP (DPCD).
    pub fn dpcd_leer(&self, p: Puerto, dir: u32, largo: usize) -> R<Vec<u8>> {
        let mut v = Vec::with_capacity(largo);
        while v.len() < largo {
            let parte = self.aux(p, 9, dir + v.len() as u32, &[], (largo - v.len()).min(16))?;
            if parte.is_empty() {
                return Err(falla!("DPCD {:#x}: el monitor contestó sin datos", dir));
            }
            v.extend(parte);
        }
        Ok(v)
    }

    pub fn dpcd_escribir(&self, p: Puerto, dir: u32, bytes: &[u8]) -> R<()> {
        self.aux(p, 8, dir, bytes, 0).map(drop)
    }

    /// Un bloque de EDID por I2C sobre AUX.
    fn bloque_aux(&self, p: Puerto, numero: usize) -> R<Vec<u8>> {
        const SIN_SOLTAR: u8 = 4;
        if numero >= 2 {
            self.aux(p, SIN_SOLTAR, u32::from(SEGMENTO >> 1), &[(numero / 2) as u8], 0)?;
        }
        self.aux(p, SIN_SOLTAR, u32::from(EDID >> 1), &[(numero % 2 * 128) as u8], 0)?;
        let mut v = Vec::with_capacity(128);
        let mut vacias = 0;
        while v.len() < 128 {
            let parte = self.aux(p, SIN_SOLTAR | 1, u32::from(EDID >> 1), &[], (128 - v.len()).min(16));
            match parte {
                Ok(b) if b.is_empty() && vacias < 32 => {
                    vacias += 1;
                    p.pausa(500);
                }
                Ok(b) if !b.is_empty() => v.extend(b),
                r => {
                    // Suelta el bus antes de rendirse.
                    let _ = self.aux(p, 1, u32::from(EDID >> 1), &[], 0);
                    r?;
                    return Err(falla!("EDID por AUX: el monitor contesta sin datos en el byte {}", v.len()));
                }
            }
        }
        self.aux(p, 1, u32::from(EDID >> 1), &[], 0)?;
        Ok(v)
    }

    fn bloque_i2c(&self, p: Puerto, numero: usize) -> R<Vec<u8>> {
        let mut v = alloc::vec![0; 128];
        let segmento = [(numero / 2) as u8];
        let posicion = [(numero % 2 * 128) as u8];
        let escrituras = [(SEGMENTO, &segmento[..]), (EDID, &posicion[..])];
        let desde = usize::from(numero < 2);
        self.i2c(p, &escrituras[desde..], Some((EDID, &mut v)))?;
        Ok(v)
    }

    /// El EDID completo. Cada bloque se reintenta hasta que su suma cuadre; si
    /// no cuadra nunca se entrega como llegó y lo juzga quien lo entiende.
    pub fn edid(&self, p: Puerto, por_aux: bool) -> R<Vec<u8>> {
        let mut todo = Vec::new();
        let mut cuantos = 1;
        while todo.len() / 128 < cuantos {
            let numero = todo.len() / 128;
            let mut leido = Err(falla!("EDID sin leer"));
            for _ in 0..4 {
                let r = if por_aux { self.bloque_aux(p, numero) } else { self.bloque_i2c(p, numero) };
                let sana = r.as_ref().is_ok_and(|b| b.iter().fold(0u8, |a, x| a.wrapping_add(*x)) == 0);
                if r.is_ok() || leido.is_err() {
                    leido = r;
                }
                if sana {
                    break;
                }
                p.pausa(5_000);
            }
            match leido {
                Ok(b) => todo.extend(b),
                // Con el bloque base basta para mostrar imagen.
                Err(_) if numero > 0 => break,
                Err(f) => return Err(f),
            }
            cuantos = pantalla::edid::bloques(&todo);
        }
        Ok(todo)
    }

    /// En un conector DP hay un monitor DP (y no un adaptador pasivo a HDMI).
    pub fn habla_dp(&self, p: Puerto) -> bool {
        self.es_dp() && self.dpcd_leer(p, 0, 1).is_ok_and(|v| v[0] >= 0x10)
    }

    /// El reloj TMDS que aguanta el adaptador pasivo enchufado a un conector DP.
    pub fn tope_adaptador_khz(&self, p: Puerto) -> u32 {
        const SENCILLO_KHZ: u32 = 165_000;
        let mut v = [0u8; 32];
        if self.i2c(p, &[(ADAPTADOR, &[0])], Some((ADAPTADOR, &mut v))).is_err() || !v.starts_with(b"DP-HDMI ADAPTOR") {
            return SENCILLO_KHZ;
        }
        // Tipo 2: dice su tope en pasos de 2,5 MHz.
        if v[16] & 0xf0 == 0xa0 && v[29] != 0 { (u32::from(v[29]) * 2_500).clamp(25_000, 300_000) } else { SENCILLO_KHZ }
    }

    /// Le dice al monitor HDMI 2.0 si la señal va aleatorizada y con el reloj
    /// a un cuarto. Devuelve `false` si el monitor no tiene ese control.
    pub fn scdc(&self, p: Puerto, rapido: bool) -> R<bool> {
        let mut version = [0u8];
        if self.i2c(p, &[(SCDC, &[1])], Some((SCDC, &mut version))).is_err() {
            return Ok(false);
        }
        self.i2c(p, &[(SCDC, &[2, 1])], None)?;
        self.i2c(p, &[(SCDC, &[0x20, if rapido { 3 } else { 0 }])], None)?;
        Ok(true)
    }

    /// Lee registros de control del monitor desde `reg`.
    pub fn control_leer(&self, p: Puerto, reg: u8, hacia: &mut [u8]) -> R<()> {
        self.i2c(p, &[(SCDC, &[reg])], Some((SCDC, hacia)))
    }

    pub fn control_escribir(&self, p: Puerto, reg: u8, valor: u8) -> R<()> {
        self.i2c(p, &[(SCDC, &[reg, valor])], None)
    }

    /// El monitor confirma que entiende la señal aleatorizada.
    pub fn scdc_aleatorio(&self, p: Puerto) -> R<bool> {
        let mut v = [0u8];
        self.i2c(p, &[(SCDC, &[0x21])], Some((SCDC, &mut v)))?;
        Ok(v[0] & 1 != 0)
    }
}
