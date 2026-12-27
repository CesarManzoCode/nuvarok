//! Un puerto paralelo de PC: SPP, EPP, ECP y los modos de IEEE 1284. Se espera
//! mirando (un rato seguido y después de a un milisegundo): no usa la
//! interrupción del puerto.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use comun_periferico::motor::{Banco, BancoPuertos};
use controlador::familias::periferico::{EstadoParalelo, InfoParalelo, ModoParalelo, PuertoParalelo};
use controlador::{Causa, Fallo, espera};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

// Registros desde la base.
const DATOS: u16 = 0;
const ESTADO: u16 = 1;
const CONTROL: u16 = 2;
const EPP_DIRECCION: u16 = 3;
const EPP_DATOS: u16 = 4;
// Registros del rango alto (el de ECP).
const FIFO: u16 = 0;
const CONFIGURACION_A: u16 = 0;
const ECR: u16 = 2;

// Estado, tal como lo da el registro.
const S_EPP_VENCIDO: u8 = 0x01;
const S_ERROR: u8 = 0x08;
const S_SELECT: u8 = 0x10;
const S_PAPEL: u8 = 0x20;
const S_ACK: u8 = 0x40;
const S_BUSY: u8 = 0x80;

// Control: un bit puesto en STROBE, AUTOFD o SELECT baja su línea.
const C_STROBE: u8 = 0x01;
const C_AUTOFD: u8 = 0x02;
const C_INIT: u8 = 0x04;
const C_SELECT: u8 = 0x08;
/// Los datos en entrada.
const C_ENTRADA: u8 = 0x20;
const C_REPOSO: u8 = C_INIT | C_SELECT;

// Modos del ECR (bits 7 a 5).
const M_SPP: u8 = 0;
const M_PS2: u8 = 1;
const M_PPF: u8 = 2;
const M_ECP: u8 = 3;
const M_EPP: u8 = 4;
const M_PRUEBA: u8 = 6;
const E_VACIA: u8 = 0x01;
const E_LLENA: u8 = 0x02;
/// serviceIntr y nErrIntrEn puestos: sin interrupciones del ECP.
const E_SIN_INTERRUPCIONES: u8 = 0x14;

// Extensibilidad de IEEE 1284.
const X_NIBBLE: u8 = 0x00;
const X_BYTE: u8 = 0x01;
const X_IDENTIFICACION: u8 = 0x04;
const X_ECP: u8 = 0x10;
const X_EPP: u8 = 0x40;

/// Lo que IEEE 1284 le da al otro lado para contestar.
const PLAZO_1284_US: u64 = 35_000;
/// Cuánto se mira seguido antes de dormir.
const MIRADA_SEGUIDA_US: u64 = 35;
const MAX_FIFO: usize = 1024;
const MAX_IDENTIFICACION: usize = 4096;

/// Lo que una tarjeta tiene distinto.
#[derive(Clone, Copy, Default)]
pub struct Rarezas {
    /// Los únicos bits del ECR que se pueden escribir (Oxford); 0, todos.
    pub ecr_mascara: u8,
    pub sin_fifo_compatible: bool,
    pub sin_fifo_ecp: bool,
    /// En 0x3BC no hay registros de EPP.
    pub sin_epp: bool,
}

#[derive(Clone, Copy, Default)]
struct Capacidades {
    ecr: bool,
    /// Los datos se pueden poner en entrada.
    bidireccional: bool,
    /// Registros de EPP por el propio puerto, o por el modo EPP del ECR.
    epp: bool,
    epp_por_ecr: bool,
    /// Bytes de la FIFO; 0 si no sirve.
    fifo: usize,
}

struct Estado {
    base: BancoPuertos,
    alto: Option<BancoPuertos>,
    rarezas: Rarezas,
    cap: Capacidades,
    /// Copia de lo escrito en el control.
    control: u8,
    modo: ModoParalelo,
    /// En ECP, si los datos van del otro lado hacia aquí.
    invertido: bool,
}

pub struct Paralelo {
    estado: Mutex<Estado>,
    /// Para mirar el estado sin esperar a una transferencia larga.
    mirada: BancoPuertos,
    cap: Capacidades,
    retirado: AtomicBool,
}

/// Espera a que `(estado & mascara) == valor`, hasta `us`.
fn esperar(e: &Estado, mascara: u8, valor: u8, us: u64) -> bool {
    let inicio = Instante::ahora();
    loop {
        if e.base.leer(ESTADO) & mascara == valor {
            return true;
        }
        let pasado = Instante::ahora().duracion_desde(inicio);
        if pasado >= Duracion::desde_us(us) {
            return false;
        }
        if pasado < Duracion::desde_us(MIRADA_SEGUIDA_US) {
            espera::pausa_us(5);
        } else {
            espera::pausa_ms(1);
        }
    }
}

/// Microsegundos que faltan para `fin`.
fn falta_us(fin: Instante) -> u64 {
    fin.duracion_desde(Instante::ahora()).como_us()
}

impl Estado {
    fn cambiar(&mut self, mascara: u8, valor: u8) {
        self.control = self.control & !mascara | valor & mascara;
        self.base.escribir(CONTROL, self.control);
    }

    fn controlar(&mut self, valor: u8) {
        self.control = valor;
        self.base.escribir(CONTROL, valor);
    }

    fn entrada(&mut self, si: bool) {
        self.cambiar(C_ENTRADA, if si { C_ENTRADA } else { 0 });
    }

    fn ecr(&self) -> u8 {
        self.alto.as_ref().map_or(0, |a| a.leer(ECR))
    }

    fn poner_ecr(&self, valor: u8) {
        if let Some(a) = &self.alto {
            let m = self.rarezas.ecr_mascara;
            // Los que limitan los bits piden además el 0 puesto.
            a.escribir(ECR, if m != 0 { valor & m | 1 } else { valor });
        }
    }

    /// Cambia de modo pasando por PS/2, como pide el ECP.
    fn modo_ecr(&self, m: u8) {
        if !self.cap.ecr {
            return;
        }
        let antes = self.ecr();
        let actual = antes >> 5;
        if actual == m {
            return;
        }
        if actual >= M_PPF && m >= M_PPF {
            self.poner_ecr(antes & 0x1f | M_PS2 << 5);
        }
        self.poner_ecr(antes & 0x1f | m << 5);
    }

    fn modo_de_reposo(&self) -> u8 {
        if self.cap.bidireccional { M_PS2 } else { M_SPP }
    }

    /// Deja el puerto en modo compatible y en reposo, sin negociar nada.
    fn iniciar(&mut self) {
        self.modo_ecr(self.modo_de_reposo());
        self.controlar(C_REPOSO);
        self.modo = ModoParalelo::Compatible;
        self.invertido = false;
    }

    fn vaciar_epp_vencido(&self) -> bool {
        if self.base.leer(ESTADO) & S_EPP_VENCIDO == 0 {
            return true;
        }
        // Unos chips lo borran leyendo dos veces, otros escribiendo 1 y otros 0.
        self.base.leer(ESTADO);
        let v = self.base.leer(ESTADO);
        self.base.escribir(ESTADO, v | S_EPP_VENCIDO);
        self.base.escribir(ESTADO, v & !S_EPP_VENCIDO);
        self.base.leer(ESTADO) & S_EPP_VENCIDO == 0
    }

    fn hay_puerto(&self) -> bool {
        for v in [0x0cu8, 0x0e] {
            self.base.escribir(CONTROL, v);
            if self.base.leer(CONTROL) & 0x0f != v {
                self.base.escribir(CONTROL, C_REPOSO);
                return [0xaau8, 0x55].iter().all(|d| {
                    self.base.escribir(DATOS, *d);
                    self.base.leer(DATOS) == *d
                });
            }
        }
        self.base.escribir(CONTROL, C_REPOSO);
        true
    }

    fn hay_ecr(&self) -> bool {
        let Some(a) = &self.alto else { return false };
        if self.rarezas.ecr_mascara != 0 {
            return true;
        }
        // Un puerto sin ECR repite ahí el registro de control.
        self.base.escribir(CONTROL, 0x0c);
        if a.leer(ECR) & 3 == 0 {
            self.base.escribir(CONTROL, 0x0e);
            let c = self.base.leer(CONTROL);
            if a.leer(ECR) & 2 == c & 2 {
                self.base.escribir(CONTROL, 0x0c);
                return false;
            }
        }
        let hay = a.leer(ECR) & 3 == 1 && {
            a.escribir(ECR, 0x34);
            a.leer(ECR) == 0x35
        };
        self.base.escribir(CONTROL, 0x0c);
        hay
    }

    fn probar_entrada(&mut self) -> bool {
        self.controlar(C_REPOSO);
        self.entrada(true);
        // Si los datos están en alta impedancia, no se lee lo escrito.
        let distinto = [0x55u8, 0xaa].iter().any(|d| {
            self.base.escribir(DATOS, *d);
            self.base.leer(DATOS) != *d
        });
        self.entrada(false);
        distinto
    }

    /// El tamaño de la FIFO del ECP, con palabras de 8 bits.
    fn medir_fifo(&mut self) -> usize {
        let Some(alto) = &self.alto else { return 0 };
        self.poner_ecr(M_SPP << 5);
        self.poner_ecr(M_PRUEBA << 5);
        let mut n = 0;
        while n < MAX_FIFO && self.ecr() & E_LLENA == 0 {
            alto.escribir(FIFO, 0xaa);
            n += 1;
        }
        self.poner_ecr(M_SPP << 5);
        if n == MAX_FIFO {
            return 0;
        }
        self.poner_ecr(0xf4);
        let palabra = (alto.leer(CONFIGURACION_A) >> 4) & 7;
        self.poner_ecr(M_SPP << 5);
        // 0 y 2 son palabras de 16 y 32 bits.
        if matches!(palabra, 0 | 2) { 0 } else { n }
    }

    fn averiguar(&mut self) {
        self.cap.ecr = self.hay_ecr();
        if !self.rarezas.sin_epp && self.base.puertos.tomar().largo() >= self.base.base.saturating_add(8) {
            self.cap.epp = self.vaciar_epp_vencido();
            if !self.cap.epp && self.cap.ecr {
                let antes = self.ecr();
                self.poner_ecr(M_EPP << 5);
                self.base.escribir(CONTROL, C_INIT);
                self.cap.epp = self.vaciar_epp_vencido();
                self.cap.epp_por_ecr = self.cap.epp;
                self.poner_ecr(antes);
            }
        }
        if self.cap.ecr {
            self.poner_ecr(M_PS2 << 5);
        }
        self.cap.bidireccional = self.probar_entrada();
        if self.cap.ecr {
            self.cap.fifo = self.medir_fifo();
        }
        self.iniciar();
    }

    // --- IEEE 1284 ----------------------------------------------------------

    /// Negocia el modo `x`. `false` si el otro lado no es IEEE 1284.
    fn negociar(&mut self, x: u8) -> Result<(), Fallo> {
        self.cambiar(C_STROBE | C_AUTOFD | C_SELECT, C_SELECT);
        espera::pausa_us(1);
        self.entrada(false);
        self.base.escribir(DATOS, x);
        espera::pausa_us(400);
        self.cambiar(C_SELECT | C_AUTOFD, C_AUTOFD);
        let mascara = S_ERROR | S_SELECT | S_PAPEL | S_ACK;
        if !esperar(self, mascara, S_ERROR | S_SELECT | S_PAPEL, PLAZO_1284_US) {
            self.cambiar(C_SELECT | C_AUTOFD, C_SELECT);
            return Err(Fallo::no_soportado("IEEE 1284 en lo conectado al puerto"));
        }
        self.cambiar(C_STROBE, C_STROBE);
        espera::pausa_us(5);
        self.cambiar(C_STROBE | C_AUTOFD, 0);
        let acepta = esperar(self, S_ACK, S_ACK, PLAZO_1284_US);
        // XFlag está alto para todo modo admitido salvo nibble.
        let bandera = self.base.leer(ESTADO) & S_SELECT != 0;
        if !acepta || (x != X_NIBBLE && !bandera) {
            self.terminar_1284(x);
            return Err(Fallo::no_soportado("ese modo en lo conectado al puerto"));
        }
        if x & X_ECP != 0 {
            self.cambiar(C_AUTOFD, C_AUTOFD);
            if !esperar(self, S_PAPEL, S_PAPEL, PLAZO_1284_US) {
                self.terminar_1284(x);
                return Err(Fallo::plazo("que el otro lado pase a ECP"));
            }
        }
        Ok(())
    }

    /// Vuelve del modo `x` al compatible.
    fn terminar_1284(&mut self, x: u8) {
        if x & X_EPP != 0 {
            self.cambiar(C_INIT, 0);
            espera::pausa_us(50);
            self.cambiar(C_SELECT | C_INIT, C_SELECT | C_INIT);
        } else {
            if x & X_ECP != 0 && self.invertido {
                let _ = self.ecp_adelante();
            }
            self.cambiar(C_SELECT | C_AUTOFD, C_SELECT);
            esperar(self, S_ACK, 0, PLAZO_1284_US);
            self.cambiar(C_AUTOFD, C_AUTOFD);
            esperar(self, S_ACK, S_ACK, PLAZO_1284_US);
            self.cambiar(C_AUTOFD, 0);
        }
        self.iniciar();
    }

    fn terminar(&mut self) {
        match self.modo {
            ModoParalelo::Compatible => self.iniciar(),
            m => self.terminar_1284(extensibilidad(m)),
        }
    }

    // --- Compatible ---------------------------------------------------------

    fn escribir_compatible(&mut self, datos: &[u8], fin: Instante) -> Result<usize, Fallo> {
        if self.cap.fifo > 0 && !self.rarezas.sin_fifo_compatible {
            return self.escribir_fifo(datos, fin, M_PPF);
        }
        self.controlar(C_REPOSO);
        let mut n = 0;
        for &b in datos {
            let listo = S_ERROR | S_BUSY;
            // La impresora puede tardar (papel, motor): se espera hasta el plazo.
            if !esperar(self, listo, listo, falta_us(fin)) {
                break;
            }
            self.base.escribir(DATOS, b);
            espera::pausa_us(1);
            self.base.escribir(CONTROL, self.control | C_STROBE);
            espera::pausa_us(1);
            self.base.escribir(CONTROL, self.control);
            espera::pausa_us(1);
            n += 1;
        }
        self.resultado_de_escritura(n, datos.len())
    }

    /// Si no salió nada, dice por qué.
    fn resultado_de_escritura(&self, n: usize, pedidos: usize) -> Result<usize, Fallo> {
        if n > 0 || pedidos == 0 {
            return Ok(n);
        }
        let s = self.base.leer(ESTADO);
        let que = if s & S_PAPEL != 0 {
            "sin papel"
        } else if s & S_SELECT == 0 {
            "apagada o fuera de línea"
        } else if s & S_ERROR == 0 {
            "avisando un error"
        } else {
            "ocupada"
        };
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("el otro lado está {} (estado {:#04x})", que, s)))
    }

    /// Por la FIFO, con el apretón de manos hecho por el chip.
    fn escribir_fifo(&mut self, datos: &[u8], fin: Instante, m: u8) -> Result<usize, Fallo> {
        let profundidad = self.cap.fifo;
        self.entrada(false);
        self.cambiar(C_STROBE | if m == M_ECP { C_AUTOFD } else { 0 }, 0);
        self.modo_ecr(m);
        let antes = self.ecr();
        self.poner_ecr(antes | E_SIN_INTERRUPCIONES);
        let mut n = 0;
        while n < datos.len() {
            let ecr = self.ecr();
            if ecr & E_LLENA != 0 {
                if fin.vencido() {
                    break;
                }
                espera::pausa_us(50);
                continue;
            }
            let cuantos = if ecr & E_VACIA != 0 { profundidad.min(datos.len() - n) } else { 1 };
            if let Some(a) = &self.alto {
                for &b in datos.iter().skip(n).take(cuantos) {
                    a.escribir(FIFO, b);
                }
            }
            n += cuantos;
        }
        let mut vacia = false;
        loop {
            if self.ecr() & E_VACIA != 0 {
                vacia = true;
                break;
            }
            if fin.vencido() {
                break;
            }
            espera::pausa_ms(1);
        }
        // Salir del modo tira lo que quedara en la FIFO.
        self.modo_ecr(self.modo_de_reposo());
        if !vacia {
            n = n.saturating_sub(profundidad);
        } else {
            esperar(self, S_BUSY, S_BUSY, PLAZO_1284_US);
        }
        self.resultado_de_escritura(n, datos.len())
    }

    // --- Nibble y byte --------------------------------------------------------

    fn leer_nibble(&mut self, destino: &mut [u8]) -> usize {
        let mut n = 0;
        for d in destino.iter_mut() {
            // nDataAvail alto: no hay más.
            if self.base.leer(ESTADO) & S_ERROR != 0 {
                self.cambiar(C_AUTOFD, C_AUTOFD);
                break;
            }
            let mut byte = 0u8;
            for mitad in 0..2 {
                self.cambiar(C_AUTOFD, C_AUTOFD);
                if !esperar(self, S_ACK, 0, PLAZO_1284_US) {
                    self.cambiar(C_AUTOFD, 0);
                    return n;
                }
                let s = self.base.leer(ESTADO) >> 3;
                let mut nibble = s & 0x07;
                if s & 0x10 == 0 {
                    nibble |= 0x08;
                }
                self.cambiar(C_AUTOFD, 0);
                if !esperar(self, S_ACK, S_ACK, PLAZO_1284_US) {
                    return n;
                }
                byte |= nibble << (4 * mitad);
            }
            *d = byte;
            n += 1;
        }
        n
    }

    fn leer_byte(&mut self, destino: &mut [u8]) -> usize {
        let mut n = 0;
        for d in destino.iter_mut() {
            if self.base.leer(ESTADO) & S_ERROR != 0 {
                self.cambiar(C_AUTOFD, C_AUTOFD);
                break;
            }
            self.entrada(true);
            self.cambiar(C_AUTOFD, C_AUTOFD);
            if !esperar(self, S_ACK, 0, PLAZO_1284_US) {
                self.cambiar(C_AUTOFD, 0);
                break;
            }
            *d = self.base.leer(DATOS);
            n += 1;
            self.cambiar(C_AUTOFD, 0);
            if !esperar(self, S_ACK, S_ACK, PLAZO_1284_US) {
                break;
            }
            self.cambiar(C_STROBE, C_STROBE);
            espera::pausa_us(5);
            self.cambiar(C_STROBE, 0);
        }
        self.entrada(false);
        n
    }

    // --- ECP ------------------------------------------------------------------

    fn ecp_atras(&mut self) -> Result<(), Fallo> {
        if self.invertido {
            return Ok(());
        }
        self.cambiar(C_AUTOFD, C_AUTOFD);
        self.entrada(true);
        espera::pausa_us(5);
        self.cambiar(C_INIT, 0);
        if !esperar(self, S_PAPEL, 0, PLAZO_1284_US) {
            return Err(Fallo::plazo("invertir el sentido del ECP"));
        }
        self.invertido = true;
        Ok(())
    }

    fn ecp_adelante(&mut self) -> Result<(), Fallo> {
        if !self.invertido {
            return Ok(());
        }
        self.cambiar(C_INIT | C_AUTOFD, C_INIT | C_AUTOFD);
        if !esperar(self, S_PAPEL, S_PAPEL, PLAZO_1284_US) {
            return Err(Fallo::plazo("volver el sentido del ECP"));
        }
        self.entrada(false);
        self.invertido = false;
        Ok(())
    }

    /// Un byte de datos o de orden, con el apretón de manos por programa.
    fn ecp_byte(&mut self, b: u8, orden: bool, fin: Instante) -> bool {
        // HostAck (AUTOFD) alto para datos, bajo para órdenes.
        let ack = if orden { C_AUTOFD } else { 0 };
        self.cambiar(C_AUTOFD | C_STROBE | C_INIT, C_INIT | ack);
        loop {
            self.base.escribir(DATOS, b);
            self.cambiar(C_STROBE, C_STROBE);
            espera::pausa_us(5);
            if esperar(self, S_BUSY, 0, PLAZO_1284_US) {
                self.cambiar(C_STROBE, 0);
                espera::pausa_us(5);
                return esperar(self, S_BUSY, S_BUSY, PLAZO_1284_US);
            }
            // Recuperación de la transferencia atascada (IEEE 1284, ECP).
            self.cambiar(C_INIT, C_INIT);
            espera::pausa_us(50);
            if self.base.leer(ESTADO) & S_PAPEL != 0 {
                self.cambiar(C_INIT, 0);
                return false;
            }
            self.cambiar(C_INIT, 0);
            espera::pausa_us(50);
            if self.base.leer(ESTADO) & S_PAPEL == 0 || fin.vencido() {
                return false;
            }
        }
    }

    fn ecp_escribir(&mut self, datos: &[u8], fin: Instante) -> Result<usize, Fallo> {
        self.ecp_adelante()?;
        if self.cap.fifo > 0 && !self.rarezas.sin_fifo_ecp {
            return self.escribir_fifo(datos, fin, M_ECP);
        }
        let mut n = 0;
        for &b in datos {
            if !self.ecp_byte(b, false, fin) {
                break;
            }
            n += 1;
        }
        self.resultado_de_escritura(n, datos.len())
    }

    fn ecp_leer(&mut self, destino: &mut [u8], fin: Instante) -> Result<usize, Fallo> {
        if !self.cap.bidireccional {
            return Err(Fallo::no_soportado("leer en ECP con un puerto de un solo sentido"));
        }
        self.ecp_atras()?;
        let base = self.control & !(C_STROBE | C_INIT | C_AUTOFD);
        self.controlar(base | C_AUTOFD);
        let mut n = 0;
        let mut repetir: Option<usize> = None;
        while n < destino.len() {
            // El otro lado tarda lo que quiera; con algo ya leído, se entrega.
            let us = if n > 0 { PLAZO_1284_US } else { falta_us(fin) };
            if !esperar(self, S_ACK, 0, us) {
                break;
            }
            let orden = repetir.is_none() && self.base.leer(ESTADO) & S_BUSY != 0;
            let byte = self.base.leer(DATOS);
            if orden {
                // Con el bit 7, una dirección de canal: ahí termina lo pedido.
                if byte & 0x80 != 0 || usize::from(byte) + 1 > destino.len() - n {
                    break;
                }
                repetir = Some(usize::from(byte) + 1);
            }
            self.controlar(base);
            if !esperar(self, S_ACK, S_ACK, PLAZO_1284_US) {
                break;
            }
            self.controlar(base | C_AUTOFD);
            if orden {
                continue;
            }
            let veces = repetir.take().unwrap_or(1);
            for d in destino.iter_mut().skip(n).take(veces) {
                *d = byte;
                n += 1;
            }
        }
        Ok(n)
    }

    // --- EPP ------------------------------------------------------------------

    /// Ciclos de EPP con los registros del puerto. Devuelve cuántos salieron.
    fn epp_por_registros(&mut self, cuantos: usize, sentido_entrada: bool, mut mover: impl FnMut(&BancoPuertos, usize)) -> usize {
        if self.cap.epp_por_ecr {
            self.modo_ecr(M_EPP);
        }
        self.controlar(C_INIT | if sentido_entrada { C_ENTRADA } else { 0 });
        let mut n = 0;
        while n < cuantos {
            mover(&self.base, n);
            if self.base.leer(ESTADO) & S_EPP_VENCIDO != 0 {
                self.vaciar_epp_vencido();
                break;
            }
            n += 1;
        }
        self.entrada(false);
        if self.cap.epp_por_ecr {
            self.modo_ecr(self.modo_de_reposo());
        }
        n
    }

    /// Un ciclo de salida por programa; `linea` es AUTOFD (datos) o SELECT (dirección).
    fn epp_salida(&mut self, b: u8, linea: u8) -> bool {
        self.base.escribir(DATOS, b);
        self.cambiar(linea, linea);
        if !esperar(self, S_BUSY, 0, 10_000) {
            self.cambiar(linea, 0);
            return false;
        }
        self.cambiar(linea, 0);
        esperar(self, S_BUSY, S_BUSY, 5_000)
    }

    fn epp_escribir(&mut self, datos: &[u8], direccion: bool) -> usize {
        if self.cap.epp {
            let registro = if direccion { EPP_DIRECCION } else { EPP_DATOS };
            return self.epp_por_registros(datos.len(), false, |b, i| {
                b.escribir(registro, datos.get(i).copied().unwrap_or(0));
            });
        }
        self.cambiar(C_STROBE | C_AUTOFD | C_SELECT | C_INIT, C_STROBE | C_INIT);
        self.entrada(false);
        let linea = if direccion { C_SELECT } else { C_AUTOFD };
        let mut n = 0;
        for &b in datos {
            if !self.epp_salida(b, linea) {
                break;
            }
            n += 1;
        }
        self.cambiar(C_STROBE, 0);
        n
    }

    fn epp_leer(&mut self, destino: &mut [u8]) -> usize {
        if self.cap.epp {
            return self.epp_por_registros(destino.len(), true, |b, i| {
                let v = b.leer(EPP_DATOS);
                if let Some(d) = destino.get_mut(i) {
                    *d = v;
                }
            });
        }
        self.cambiar(C_STROBE | C_AUTOFD | C_SELECT | C_INIT, C_INIT);
        self.entrada(true);
        let mut n = 0;
        for d in destino.iter_mut() {
            self.cambiar(C_AUTOFD, C_AUTOFD);
            if !esperar(self, S_BUSY, 0, PLAZO_1284_US) {
                self.cambiar(C_AUTOFD, 0);
                break;
            }
            *d = self.base.leer(DATOS);
            self.cambiar(C_AUTOFD, 0);
            if !esperar(self, S_BUSY, S_BUSY, 5_000) {
                break;
            }
            n += 1;
        }
        self.entrada(false);
        n
    }

    /// Negocia `x | identificación` y lee la cadena.
    fn identificacion(&mut self, fin: Instante) -> Result<String, Fallo> {
        self.terminar();
        self.negociar(X_NIBBLE | X_IDENTIFICACION)?;
        // Los dos primeros bytes son el largo, contándose a sí mismos.
        let mut largo = [0u8; 2];
        let mut texto = Vec::new();
        let hecho = if self.leer_nibble(&mut largo) == 2 {
            let n = usize::from(u16::from_be_bytes(largo)).saturating_sub(2).min(MAX_IDENTIFICACION);
            texto.resize(n, 0);
            let mut leido = 0;
            while leido < n && !fin.vencido() {
                let mas = texto.get_mut(leido..).map_or(0, |resto| self.leer_nibble(resto));
                if mas == 0 {
                    break;
                }
                leido += mas;
            }
            texto.truncate(leido);
            Ok(())
        } else {
            Err(Fallo::protocolo("no mandó el largo de su identificación"))
        };
        self.terminar_1284(X_NIBBLE);
        hecho?;
        while texto.last() == Some(&0) {
            texto.pop();
        }
        Ok(String::from_utf8_lossy(&texto).into_owned())
    }
}

fn extensibilidad(m: ModoParalelo) -> u8 {
    match m {
        ModoParalelo::Compatible | ModoParalelo::Nibble => X_NIBBLE,
        ModoParalelo::Byte => X_BYTE,
        ModoParalelo::Epp => X_EPP,
        ModoParalelo::Ecp => X_ECP,
    }
}

impl Paralelo {
    /// Comprueba que haya un puerto y averigua qué sabe hacer.
    pub fn nuevo(base: BancoPuertos, alto: Option<BancoPuertos>, rarezas: Rarezas) -> Option<Paralelo> {
        let mirada = BancoPuertos { puertos: alloc::sync::Arc::clone(&base.puertos), base: base.base };
        let mut e = Estado {
            base,
            alto,
            rarezas,
            cap: Capacidades::default(),
            control: C_REPOSO,
            modo: ModoParalelo::Compatible,
            invertido: false,
        };
        if !e.hay_puerto() {
            return None;
        }
        e.averiguar();
        let cap = e.cap;
        Some(Paralelo { estado: Mutex::new(e), mirada, cap, retirado: AtomicBool::new(false) })
    }

    pub fn retirar(&self) {
        self.retirado.store(true, Ordering::Release);
    }

    fn vivo(&self) -> Result<(), Fallo> {
        if self.retirado.load(Ordering::Acquire) {
            return Err(Fallo::ausente("el puerto paralelo"));
        }
        Ok(())
    }

    /// Antes de dormir: se deja en reposo.
    pub fn dormir(&self) {
        self.estado.tomar().terminar();
    }

    /// Al despertar, lo que se hubiera negociado se perdió.
    pub fn despertar(&self) -> Result<(), Fallo> {
        let mut e = self.estado.tomar();
        if !e.hay_puerto() {
            return Err(Fallo::ausente("el puerto paralelo no volvió tras despertar"));
        }
        e.iniciar();
        Ok(())
    }

    pub fn describir(&self) -> String {
        let c = self.cap;
        format!(
            "{}{}{}{}",
            if c.ecr { "ECP" } else { "SPP" },
            if c.bidireccional { ", de dos sentidos" } else { "" },
            if c.epp { ", EPP por el chip" } else { "" },
            if c.fifo > 0 { format!(", FIFO de {} bytes", c.fifo) } else { String::new() },
        )
    }
}

impl PuertoParalelo for Paralelo {
    fn abrir(&self) -> Result<(), Fallo> {
        self.vivo()?;
        self.estado.tomar().iniciar();
        Ok(())
    }

    fn cerrar(&self) {
        self.estado.tomar().terminar();
    }

    fn info(&self) -> InfoParalelo {
        let mut modos = alloc::vec![ModoParalelo::Compatible, ModoParalelo::Nibble];
        if self.cap.bidireccional {
            modos.extend([ModoParalelo::Byte, ModoParalelo::Epp, ModoParalelo::Ecp]);
        }
        InfoParalelo { chip: self.describir(), modos, fifo: u16::try_from(self.cap.fifo).unwrap_or(u16::MAX) }
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        self.vivo()?;
        let mut e = self.estado.tomar();
        e.terminar();
        // IEEE 1284: nINIT bajo 50 µs como mínimo.
        e.cambiar(C_INIT, 0);
        espera::pausa_us(100);
        e.iniciar();
        Ok(())
    }

    fn estado(&self) -> Result<EstadoParalelo, Fallo> {
        self.vivo()?;
        let s = self.mirada.leer(ESTADO);
        Ok(EstadoParalelo {
            ocupado: s & S_BUSY == 0,
            ack: s & S_ACK == 0,
            sin_papel: s & S_PAPEL != 0,
            seleccionado: s & S_SELECT != 0,
            error: s & S_ERROR == 0,
            crudo: s,
        })
    }

    fn modo(&self) -> ModoParalelo {
        self.estado.tomar().modo
    }

    fn fijar_modo(&self, modo: ModoParalelo) -> Result<(), Fallo> {
        self.vivo()?;
        let mut e = self.estado.tomar();
        if e.modo == modo {
            return Ok(());
        }
        e.terminar();
        if modo == ModoParalelo::Compatible {
            return Ok(());
        }
        if !e.cap.bidireccional && modo != ModoParalelo::Nibble {
            return Err(Fallo::no_soportado("ese modo en un puerto de un solo sentido"));
        }
        e.negociar(extensibilidad(modo))?;
        e.modo = modo;
        Ok(())
    }

    fn identificacion(&self, plazo_ms: u32) -> Result<String, Fallo> {
        self.vivo()?;
        let fin = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        self.estado.tomar().identificacion(fin)
    }

    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<usize, Fallo> {
        self.vivo()?;
        let fin = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        let mut e = self.estado.tomar();
        match e.modo {
            ModoParalelo::Compatible => e.escribir_compatible(datos, fin),
            ModoParalelo::Ecp => e.ecp_escribir(datos, fin),
            ModoParalelo::Epp => {
                let n = e.epp_escribir(datos, false);
                e.resultado_de_escritura(n, datos.len())
            }
            // Los modos de vuelta solo traen: para mandar se sale de ellos.
            ModoParalelo::Nibble | ModoParalelo::Byte => {
                e.terminar();
                e.escribir_compatible(datos, fin)
            }
        }
    }

    fn leer(&self, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo> {
        self.vivo()?;
        let fin = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        let mut e = self.estado.tomar();
        match e.modo {
            ModoParalelo::Compatible => Err(Fallo::nuevo(
                Causa::Argumento,
                "en modo compatible no se lee: fije antes nibble, byte, EPP o ECP",
            )),
            ModoParalelo::Ecp => e.ecp_leer(destino, fin),
            ModoParalelo::Epp => Ok(e.epp_leer(destino)),
            m => loop {
                let n = if m == ModoParalelo::Byte { e.leer_byte(destino) } else { e.leer_nibble(destino) };
                if n > 0 || fin.vencido() {
                    return Ok(n);
                }
                espera::pausa_ms(1);
            },
        }
    }

    fn direccion(&self, valor: u8, plazo_ms: u32) -> Result<(), Fallo> {
        self.vivo()?;
        let fin = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        let mut e = self.estado.tomar();
        match e.modo {
            ModoParalelo::Epp => {
                if e.epp_escribir(&[valor], true) == 1 {
                    Ok(())
                } else {
                    Err(Fallo::plazo("el ciclo de dirección EPP"))
                }
            }
            ModoParalelo::Ecp => {
                if valor > 0x7f {
                    return Err(Fallo::nuevo(Causa::Argumento, "los canales de ECP van de 0 a 127"));
                }
                e.ecp_adelante()?;
                if e.ecp_byte(valor | 0x80, true, fin) {
                    Ok(())
                } else {
                    Err(Fallo::plazo("la orden de canal ECP"))
                }
            }
            _ => Err(Fallo::nuevo(Causa::Argumento, "solo EPP y ECP tienen direcciones")),
        }
    }
}
