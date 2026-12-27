//! Los registros del THC en su modo de siempre: órdenes SPI de una en una para
//! configurar el digitalizador, y anillos de DMA para los datos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros};
use controlador::{Fallo, espera};

pub const VENTANA: usize = 0x1300;

const LTR: usize = 0x14;
const CONTROL: usize = 0x1008;
const CONFIG_SPI: usize = 0x1010;
const CONTROL_ERRORES: usize = 0x1020;
const ESTADO_ERRORES: usize = 0x1024;
const BANDERAS_ERROR: usize = 0x1028;
const ORDEN: usize = 0x1040;
const ORDEN_CODIGO: usize = 0x1041;
const ORDEN_LARGO: usize = 0x1042;
const ORDEN_ESTADO: usize = 0x1044;
const ORDEN_DONDE: usize = 0x1048;
const ORDEN_DATOS: usize = 0x104c;
const TX_DIRECCION: usize = 0x1090;
const TX_CONTROL: usize = 0x1098;
const TX_TRAMOS: usize = 0x109b;
const TX_ESTADO: usize = 0x109c;
const CAUSA: usize = 0x10bc;
/// El segundo anillo de entrada: el que usan los aparatos conocidos.
const RX: usize = 0x1200;
const RX_CUANTOS: usize = RX + 0x08;
const RX_TRAMOS: usize = RX + 0x09;
const RX_CONTROL: usize = RX + 0x0c;
const RX_CABEZA: usize = RX + 0x0d;
const RX_COLA: usize = RX + 0x0e;
const RX_CONTROL2: usize = RX + 0x0f;
const RX_ESTADO: usize = RX + 0x10;
/// Del primer canal: su estado dice cuándo se puede leer la configuración.
const RX0_ESTADO: usize = 0x1110;
const RX0_INICIO: usize = 0x1128;

const QUIETAR: u32 = 1 << 1;
const QUIETO: u32 = 1 << 2;
const SIN_REINICIO: u32 = 1 << 3;
const LISTO: u32 = 1 << 29;
const ORDEN_OCUPADA: u32 = 1 << 3;
const ORDEN_HECHA: u32 = 1 << 0;
const ORDEN_FALLO: u32 = 1 << 1;
const LEER: u8 = 4;
const ESCRIBIR: u8 = 6;
const RX_FALLO: u32 = 1 << 3;
const RX_LISTO: u32 = 1 << 4;
const RX_HAY: u32 = 1 << 5;
const RX_ENCENDIDO: u32 = 1 << 8;
const VUELTA: u8 = 0x80;
const FIN: u32 = 1 << 24;

const BUFERES: usize = 16;
const TRAMO: usize = 16;
/// La cabecera de cada entrada.
const CABECERA_RX: usize = 64;

/// La configuración del digitalizador, por SPI: 64 bytes.
const DONDE_TACTO: u32 = 0x0c;
const FIRMA: u32 = 0x4349_5424;
const TACTO_ENCENDIDO: u32 = 1 << 0;
const TACTO_INFORMES_HID: u32 = 1 << 2;
const TACTO_ENERGIA_PLENA: u32 = 3 << 3;

pub enum Codigo {
    Entrada,
    Caracteristica,
    Descriptor,
    Reinicio,
}

pub struct Chip {
    r: Registros,
    aparato: Aparato,
    alder: bool,
    tabla_rx: Coherente,
    rx: Vec<Coherente>,
    largo_rx: usize,
    recibidos: usize,
    tabla_tx: Coherente,
    tx: Coherente,
    largo_tx: usize,
    pub fabricante: u16,
    pub producto: u16,
    pub version: u16,
    tacto: u32,
}

/// Espera a que `leer() & mascara == valor`, hasta un segundo.
fn esperar(que: &str, mascara: u32, valor: u32, leer: impl Fn() -> u32) -> Result<(), Fallo> {
    let limite = Instante::ahora().mas(Duracion::desde_ms(1000));
    loop {
        let v = leer();
        if v & mascara == valor {
            return Ok(());
        }
        if Instante::ahora() >= limite {
            return Err(Fallo::protocolo(format!("el controlador táctil no {}: registro en {:#010x}", que, v)));
        }
        espera::pausa_ms(1);
    }
}

/// Un tiempo como lo quiere el registro de latencia: diez bits y una escala de 32.
fn latencia(ns: u64) -> u32 {
    let (mut v, mut escala) = (ns, 0u32);
    while v > 0x3ff {
        escala += 1;
        v >>= 5;
    }
    if escala > 5 {
        (escala, v) = (5, 0x3ff);
    }
    v as u32 | escala << 10
}

impl Chip {
    pub fn nuevo(aparato: Aparato, alder: bool) -> Result<Chip, Fallo> {
        let r = Registros::bar(&aparato, 0, VENTANA)?;
        aparato.bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus maestro", e))?;
        let dma = Dma::nuevo(&aparato, 64)?;
        let largo = 4096;
        Ok(Chip {
            r,
            tabla_rx: dma.coherente(BUFERES * TRAMO)?,
            rx: Vec::new(),
            largo_rx: largo,
            recibidos: 0,
            tabla_tx: dma.coherente(TRAMO)?,
            tx: dma.coherente(largo)?,
            largo_tx: largo,
            fabricante: 0,
            producto: 0,
            version: 0,
            tacto: 0,
            aparato,
            alder,
        })
    }

    pub fn ausente(&self) -> bool {
        self.r.leer32(CONTROL) == u32::MAX
    }

    /// Quieto, sin DMA ni interrupciones.
    pub fn apagar(&self) -> Result<(), Fallo> {
        let r = &self.r;
        r.cambiar32(CONTROL, 0, QUIETAR);
        esperar("se aquietó", QUIETO, QUIETO, || r.leer32(CONTROL))?;
        r.cambiar32(CONTROL, SIN_REINICIO, 0);
        r.cambiar8(ORDEN, 1, 0);
        r.cambiar8(TX_CONTROL, 1 | 8, 0);
        r.cambiar8(RX_CONTROL, 0x3b, 0);
        r.escribir32(CONTROL_ERRORES, 0);
        r.escribir32(BANDERAS_ERROR, u32::MAX);
        r.escribir32(ESTADO_ERRORES, 1 << 28 | 1 << 30);
        r.escribir32(ORDEN_ESTADO, ORDEN_HECHA | ORDEN_FALLO);
        r.escribir32(RX_ESTADO, RX_FALLO | RX_LISTO | RX_HAY);
        r.escribir32(TX_ESTADO, 0b111);
        Ok(())
    }

    fn configurar_spi(&self, divisor: u32, entre_ocho: bool, modo_lectura: u32) {
        let ocupados = 3 << 2 | 7 << 4 | 3 << 18 | 7 << 20 | 1 << 23;
        let v = modo_lectura << 2 | divisor << 4 | divisor << 20 | u32::from(entre_ocho) << 23;
        self.r.cambiar32(CONFIG_SPI, ocupados, v);
    }

    /// Una orden SPI al digitalizador, de hasta 64 bytes.
    fn orden(&self, codigo: u8, donde: u32, datos: &mut [u32]) -> Result<(), Fallo> {
        let r = &self.r;
        let largo = (datos.len().min(16) * 4) as u16;
        esperar("terminó la orden anterior", ORDEN_OCUPADA, 0, || r.leer32(ORDEN_ESTADO))?;
        r.escribir32(ORDEN_ESTADO, ORDEN_HECHA | ORDEN_FALLO);
        r.escribir8(ORDEN_CODIGO, codigo);
        r.escribir16(ORDEN_LARGO, largo);
        r.escribir32(ORDEN_DONDE, donde);
        for (i, &d) in datos.iter().take(16).enumerate() {
            r.escribir32(ORDEN_DATOS + 4 * i, d);
        }
        r.cambiar8(ORDEN, 0, 1);
        esperar("terminó la orden", ORDEN_OCUPADA, 0, || r.leer32(ORDEN_ESTADO))?;
        if r.leer32(ORDEN_ESTADO) & (ORDEN_HECHA | ORDEN_FALLO) != ORDEN_HECHA || r.leer16(ORDEN_LARGO) != largo {
            return Err(Fallo::protocolo(format!("falló la orden SPI {} en {:#x}", codigo, donde)));
        }
        for (i, d) in datos.iter_mut().take(16).enumerate() {
            *d = r.leer32(ORDEN_DATOS + 4 * i);
        }
        r.escribir32(ORDEN_ESTADO, ORDEN_HECHA | ORDEN_FALLO);
        Ok(())
    }

    fn encender_tacto(&mut self, encendido: bool) -> Result<(), Fallo> {
        let mut v = self.tacto & !0x3f | TACTO_INFORMES_HID;
        if encendido {
            v |= TACTO_ENCENDIDO | TACTO_ENERGIA_PLENA;
        }
        self.tacto = v;
        self.orden(ESCRIBIR, DONDE_TACTO, &mut [v])
    }

    /// Reinicia el digitalizador, lee su configuración y deja los anillos puestos.
    pub fn iniciar(&mut self, anotar: &mut dyn FnMut(String)) -> Result<(), Fallo> {
        let estaba = self.r.leer32(CONTROL) & SIN_REINICIO != 0;
        self.apagar()?;
        let r = &self.r;
        esperar("quedó listo", LISTO, LISTO, || r.leer32(CONTROL))?;
        if estaba {
            espera::pausa_ms(100);
        }
        // Latencia tolerada: 50 µs trabajando y 100 ms en reposo.
        r.escribir32(LTR, 1 | 4 | 8 | latencia(50_000) << 17 | latencia(100_000_000) << 7);
        // Hasta saber lo que admite, lento y de un hilo.
        self.configurar_spi(2, true, 0);
        r.cambiar32(RX0_INICIO, 0, 1 << 31);
        if self.alder {
            r.cambiar32(RX0_INICIO, 0, 1 << 5);
        }
        r.cambiar32(CONTROL, QUIETAR, 0);
        esperar("salió del reposo", QUIETO, 0, || r.leer32(CONTROL))?;
        let mut intentos = 0;
        loop {
            r.cambiar32(CONTROL, 0, SIN_REINICIO);
            match esperar("contestó al reinicio", 0x0f, 2, || r.leer32(CAUSA)) {
                Ok(()) => break,
                Err(f) if intentos >= 5 => return Err(f),
                Err(_) => {
                    intentos += 1;
                    r.cambiar32(CONTROL, SIN_REINICIO, 0);
                    espera::pausa_ms(1000);
                }
            }
        }
        esperar("dejó leer la configuración", RX_LISTO, RX_LISTO, || r.leer32(RX0_ESTADO))?;
        let mut config;
        let mut intentos = 0;
        loop {
            config = [0u32; 16];
            self.orden(LEER, 0, &mut config)?;
            if config[5] == FIRMA {
                break;
            }
            intentos += 1;
            if intentos > 10 {
                return Err(Fallo::no_soportado(&format!(
                    "el digitalizador no contesta como tal (firma {:#010x}); puede ser de los que hablan HID sobre SPI \
                     rápido, que necesita el _DSM de este aparato PCI",
                    config[5]
                )));
            }
            espera::pausa_ms(100);
        }
        let medidas = config[2];
        let spi = config[6];
        self.fabricante = config[7] as u16;
        self.producto = (config[7] >> 16) as u16;
        self.version = config[8] as u16;
        self.tacto = config[3];
        let divisor = (spi >> 1) & 7;
        if divisor == 0 {
            return Err(Fallo::protocolo("el digitalizador pide un reloj imposible"));
        }
        // Lee con los hilos que admita; escribe con uno.
        let modo = if spi & 1 << 7 != 0 { 2 } else { u32::from(spi & 1 << 6 != 0) };
        self.configurar_spi(divisor, spi & 1 << 4 != 0, modo);
        self.encender_tacto(true)?;
        let largo_rx = (((medidas & 0x3fff) as usize + 1) << 6).clamp(4096, 0x4_0000);
        let largo_tx = ((((medidas >> 14) & 0x3ff) as usize + 1) << 6).clamp(4096, 0x1_0000);
        anotar(format!(
            "digitalizador {:04x}:{:04x} revisión {}, entradas de hasta {} bytes",
            self.fabricante, self.producto, self.version, largo_rx
        ));
        self.anillos(largo_rx, largo_tx)
    }

    fn poner_tramo(tabla: &Coherente, i: usize, bus: u64, largo: usize) {
        // La dirección va en unidades de 1 KiB.
        tabla.escribir(i * TRAMO, bus >> 10);
        tabla.escribir(i * TRAMO + 8, largo as u32 | FIN);
        tabla.escribir(i * TRAMO + 12, 0u32);
    }

    fn anillos(&mut self, largo_rx: usize, largo_tx: usize) -> Result<(), Fallo> {
        let dma = Dma::nuevo(&self.aparato, 64)?;
        if largo_rx > self.largo_rx || self.rx.is_empty() {
            self.rx.clear();
            for _ in 0..BUFERES {
                self.rx.push(dma.coherente(largo_rx)?);
            }
            self.largo_rx = largo_rx;
        }
        if largo_tx > self.largo_tx {
            self.tx = dma.coherente(largo_tx)?;
            self.largo_tx = largo_tx;
        }
        let r = &self.r;
        r.escribir8(RX_CONTROL2, 0x80);
        r.escribir64_partido(RX, self.tabla_rx.bus());
        r.escribir8(RX_CUANTOS, (BUFERES - 1) as u8);
        // Cada búfer es contiguo: un tramo.
        r.escribir8(RX_TRAMOS, 0);
        if r.leer8(RX_CABEZA) != 0 {
            return Err(Fallo::protocolo("el anillo de entrada no quedó al principio"));
        }
        for (i, b) in self.rx.iter().enumerate() {
            Chip::poner_tramo(&self.tabla_rx, i, b.bus(), self.largo_rx);
        }
        publicar();
        r.escribir8(RX_COLA, VUELTA);
        self.recibidos = 0;
        r.escribir64_partido(TX_DIRECCION, self.tabla_tx.bus());
        r.escribir8(TX_TRAMOS, 0);
        // Encendido, con interrupción por dato y por fallo.
        r.cambiar8(RX_CONTROL, 0, 1 | 1 << 3 | 1 << 5);
        esperar("encendió el anillo de entrada", RX_ENCENDIDO, RX_ENCENDIDO, || r.leer32(RX_ESTADO))
    }

    /// Manda una orden HID: código, largo y datos en múltiplos de cuatro.
    pub fn mandar(&mut self, codigo: u32, datos: &[u8]) -> Result<(), Fallo> {
        let total = 8 + datos.len().next_multiple_of(4);
        if total > self.largo_tx {
            return Err(Fallo::protocolo("un informe de salida demasiado largo"));
        }
        self.tx.poner_cero(0, total);
        self.tx.escribir(0, codigo);
        self.tx.escribir(4, datos.len() as u32);
        self.tx.copiar_a(8, datos);
        Chip::poner_tramo(&self.tabla_tx, 0, self.tx.bus(), total);
        publicar();
        let r = &self.r;
        r.cambiar8(TX_CONTROL, 0, 1);
        esperar("mandó la orden", 1, 0, || u32::from(r.leer8(TX_CONTROL)))?;
        r.escribir32(TX_ESTADO, 1);
        Ok(())
    }

    /// Lo llegado al anillo desde la última vez. `notas` recibe los fallos.
    pub fn recibir(&mut self, notas: &mut Vec<String>) -> Vec<(Codigo, Vec<u8>)> {
        let r = &self.r;
        let errores = r.leer32(BANDERAS_ERROR);
        if errores != 0 {
            r.escribir32(BANDERAS_ERROR, errores);
            notas.push(format!("el controlador táctil marca errores {:#010x}", errores));
        }
        r.escribir32(RX_ESTADO, RX_FALLO | RX_LISTO | RX_HAY);
        let cabeza = r.leer8(RX_CABEZA);
        let mut llegados = Vec::new();
        for _ in 0..=BUFERES {
            let i = self.recibidos % BUFERES;
            let cola = i as u8 | if (self.recibidos / BUFERES) & 1 != 0 { 0 } else { VUELTA };
            r.escribir8(RX_COLA, cola);
            if cola == cabeza ^ VUELTA {
                break;
            }
            recoger();
            let largo = (self.tabla_rx.leer32(i * TRAMO + 8) & 0xff_ffff) as usize;
            if let Some(bufer) = self.rx.get(i).filter(|_| (CABECERA_RX..=self.largo_rx).contains(&largo)) {
                let codigo = bufer.leer32(0);
                let dicho = bufer.leer32(4) as usize;
                let codigo = match codigo {
                    3 => Some(Codigo::Entrada),
                    4 => Some(Codigo::Caracteristica),
                    5 => Some(Codigo::Descriptor),
                    7 => Some(Codigo::Reinicio),
                    _ => None,
                };
                match codigo {
                    Some(c) if CABECERA_RX.checked_add(dicho) == Some(largo) => {
                        let mut datos = alloc::vec![0u8; dicho];
                        bufer.copiar_de(CABECERA_RX, &mut datos);
                        llegados.push((c, datos));
                    }
                    _ => notas.push(format!("una entrada que no se entiende, de {} bytes", largo)),
                }
                Chip::poner_tramo(&self.tabla_rx, i, bufer.bus(), self.largo_rx);
                publicar();
            } else {
                notas.push(format!("una entrada de {} bytes", largo));
            }
            self.recibidos = self.recibidos.wrapping_add(1);
        }
        llegados
    }

    /// De la latencia de trabajo a la de reposo, si sigue en la de trabajo.
    pub fn reposar(&self) {
        let ltr = self.r.leer32(LTR);
        if ltr & (3 << 30) == 1 << 30 {
            self.r.escribir32(LTR, ltr | 2 | 8);
        }
    }

    pub fn dormir(&mut self) -> Result<(), Fallo> {
        self.encender_tacto(false)?;
        self.apagar()
    }
}
