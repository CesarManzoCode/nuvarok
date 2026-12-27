//! Módulo del MediaTek T700 (módem 5G FM350) por PCIe. El control va por las
//! colas CLDMA con la cabecera CCCI (MBIM y órdenes AT, cada uno en su canal)
//! tras un saludo de tres pasos; los paquetes IP, por DPMAIF.

#![no_std]
#![no_main]

extern crate alloc;

mod arranque;
mod chip;
mod cldma;
mod dpmaif;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use biblioteca::hilo;
use biblioteca::tiempo::{Duracion, monotonico};
use controlador::familias::Comun;
use controlador::familias::modem::{ControladorModem, Habla, Modem, Novedades, OfertaDatos, PuertoControl, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla, espera};

use crate::arranque::{Marcha, Paso};
use crate::chip::{Chip, causa, d2h, h2d};
use crate::cldma::Cldma;
use crate::dpmaif::Dpmaif;

const AVISO_IRQ: u32 = 1;

/// Cabecera CCCI: cabecera de paquete, largo, estado y extra.
const CABECERA: usize = 16;
/// El estado lleva además el bit 31 en todo lo que se envía.
const AFIRMADO: u32 = 1 << 31;
const SIN_DATOS: u32 = 0xffff_ffff;

/// Canales (de entrada, de salida) y cola de salida.
#[derive(Clone, Copy)]
struct Canal {
    entra: u16,
    sale: u16,
    cola: usize,
}

const CONTROL_AP: Canal = Canal { entra: 0x1000, sale: 0x1001, cola: 0 };
const CONTROL_MD: Canal = Canal { entra: 0x2000, sale: 0x2001, cola: 0 };
const MBIM: Canal = Canal { entra: 0x20d0, sale: 0x20d1, cola: 2 };
const AT: Canal = Canal { entra: 0x200a, sale: 0x200c, cola: 5 };
/// Índices en los contadores de secuencia.
const SEQ_AP: usize = 0;
const SEQ_MD: usize = 1;
const SEQ_MBIM: usize = 2;
const SEQ_AT: usize = 3;

// Mensajes de control.
const SALUDO1: u32 = 0;
const SALUDO2: u32 = 1;
const SALUDO3: u32 = 2;
const EXCEPCION_CONTROL: u32 = 4;
const PUERTOS: u32 = 9;

const PATRON: u32 = 0x4943_4343;
const CARACTERISTICAS: usize = 64;
const CONSULTA: usize = 4 + CARACTERISTICAS + 4;
const OBLIGATORIA: u8 = 2;

const MAXIMO_CONTROL: usize = cldma::BUFER - CABECERA;
const COLA_PUERTO: usize = 256;
const LARGO_MENSAJE: usize = 65536;
const MIRAR_NS: i64 = 500_000_000;

controlador::modulo! {
    nombre: "ctl-modem-t7xx",
    familia: Modem,
    reglas: &[Regla::pci(0x14c3, 0x4d75)],
    firmware: &[],
    iniciar: iniciar,
}

/// El control: los dos CLDMA y los contadores de secuencia.
struct Enlace {
    md: Cldma,
    ap: Cldma,
    secuencias: [u16; 4],
}

impl Enlace {
    fn enviar(&mut self, chip: &Chip, canal: Canal, seq: usize, paquete: u32, datos: &[u8]) -> Result<bool, Fallo> {
        let largo = CABECERA + datos.len();
        let n = self.secuencias.get(seq).copied().unwrap_or(0);
        let estado = u32::from(canal.sale) | u32::from(n & 0x7fff) << 16 | AFIRMADO;
        let mut p = Vec::with_capacity(largo);
        for v in [paquete, largo as u32, estado, 0] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        p.extend_from_slice(datos);
        let cldma = if seq == SEQ_AP { &mut self.ap } else { &mut self.md };
        let cupo = cldma.enviar(chip, canal.cola, &p)?;
        if cupo && let Some(s) = self.secuencias.get_mut(seq) {
            *s = n.wrapping_add(1);
        }
        Ok(cupo)
    }

    fn mensaje(&mut self, chip: &Chip, ap: bool, id: u32, datos: &[u8]) -> Result<(), Fallo> {
        self.control(chip, ap, id, 0, datos)
    }

    /// Los de excepción llevan su seña en la cabecera.
    fn mensaje_de_excepcion(&mut self, chip: &Chip, ap: bool, id: u32, sena: u32) -> Result<(), Fallo> {
        self.control(chip, ap, id, sena, &[])
    }

    fn control(&mut self, chip: &Chip, ap: bool, id: u32, sena: u32, datos: &[u8]) -> Result<(), Fallo> {
        let mut m = Vec::with_capacity(12 + datos.len());
        for v in [id, sena, datos.len() as u32] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        m.extend_from_slice(datos);
        let (canal, seq) = if ap { (CONTROL_AP, SEQ_AP) } else { (CONTROL_MD, SEQ_MD) };
        let paquete = if datos.is_empty() { SIN_DATOS } else { 0 };
        if self.enviar(chip, canal, seq, paquete, &m)? {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::Lleno, "la cola de control del módem está llena"))
        }
    }

    /// Lo llegado, ya sin cabecera CCCI: (canal, datos).
    fn recibir(&mut self, chip: &Chip) -> Vec<(u16, Vec<u8>)> {
        let mut crudo = VecDeque::new();
        self.md.recibir(chip, &mut crudo);
        self.ap.recibir(chip, &mut crudo);
        let mut salida = Vec::new();
        for p in crudo {
            let (Some(largo), Some(estado)) = (palabra(&p, 4), palabra(&p, 8)) else { continue };
            if let Some(d) = p.get(CABECERA..(largo as usize).min(p.len())) {
                salida.push((estado as u16, d.to_vec()));
            }
        }
        salida
    }
}

fn palabra(d: &[u8], en: usize) -> Option<u32> {
    d.get(en..en.checked_add(4)?)?.try_into().ok().map(u32::from_le_bytes)
}

/// (identificador, datos) de un mensaje de control.
fn de_control(d: &[u8]) -> Option<(u32, &[u8])> {
    let id = palabra(d, 0)?;
    let largo = palabra(d, 8)? as usize;
    Some((id, d.get(12..12usize.checked_add(largo)?.min(d.len()))?))
}

/// Lo que se le exige en el saludo: enumerar los puertos.
fn exigidas(ap: bool) -> [u8; CARACTERISTICAS] {
    let mut nuestra = [0u8; CARACTERISTICAS];
    if let Some(c) = nuestra.get_mut(usize::from(ap)) {
        *c = OBLIGATORIA;
    }
    nuestra
}

/// El primer paso del saludo con uno de los dos sistemas del módem, cuando lo
/// pide.
fn pedir_saludo(chip: &Chip, enlace: &mut Enlace, ap: bool) -> Result<(), Fallo> {
    let mut consulta = Vec::with_capacity(CONSULTA);
    consulta.extend_from_slice(&PATRON.to_le_bytes());
    consulta.extend_from_slice(&exigidas(ap));
    consulta.extend_from_slice(&PATRON.to_le_bytes());
    enlace.mensaje(chip, ap, SALUDO1, &consulta)
}

/// El tercero: se revisa lo que contestó y se acepta.
fn contestar_saludo(chip: &Chip, enlace: &mut Enlace, ap: bool, datos: &[u8]) -> Result<(), Fallo> {
    let nuestra = exigidas(ap);
    if datos.len() < CONSULTA || palabra(datos, 0) != Some(PATRON) || palabra(datos, CONSULTA - 4) != Some(PATRON) {
        return Err(Fallo::protocolo("el saludo del módem no trae sus características"));
    }
    let suya = datos.get(4..4 + CARACTERISTICAS).unwrap_or_default();
    // Las que acompañan: lo que exigimos tiene que venir como obligatorio.
    let mut en = CONSULTA;
    for exigida in nuestra {
        let (Some(rasgo), Some(largo)) = (datos.get(en..en + 8), palabra(datos, en.saturating_add(4))) else { break };
        let Some(sigue) = en.checked_add(8).and_then(|e| e.checked_add(largo as usize)).filter(|&s| s <= datos.len()) else { break };
        if exigida & 0xf == OBLIGATORIA && rasgo.get(1).is_none_or(|s| s & 0xf != OBLIGATORIA) {
            return Err(Fallo::no_soportado("el módem sin enumeración de puertos"));
        }
        en = sigue;
    }
    // Se contesta por cada característica suya que no sea obligatoria.
    let mut final_ = Vec::new();
    for (i, &s) in suya.iter().enumerate() {
        if s & 0xf == OBLIGATORIA {
            continue;
        }
        let apoyo = if s & 0xf == 0 { s } else { 0 };
        final_.extend_from_slice(&[i as u8, apoyo, 0, 0, 0, 0, 0, 0]);
    }
    enlace.mensaje(chip, ap, SALUDO3, &final_)
}

struct ModemT7xx {
    chip: Chip,
    enlace: Enlace,
    dpmaif: Dpmaif,
    vectores: Vectores,
    aparato: Aparato,
    bar2: u64,
    diario: Diario,
    nombre: String,
    /// La puesta en marcha o la excepción, si hay una a medias.
    marcha: Marcha,
    /// El método de ACPI con que la familia debe reiniciar el aparato.
    reinicio: Option<&'static str>,
    /// El camino de datos está en marcha.
    datos_listos: bool,
    activos: bool,
    /// [MBIM, AT].
    puertos: [VecDeque<Vec<u8>>; 2],
    /// El mensaje MBIM que aún no llegó entero.
    parcial: Vec<u8>,
    llegados: VecDeque<(u8, Vec<u8>)>,
    proximo: i64,
    caido: bool,
    enviados: u64,
    recibidos: u64,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorModem>, Fallo> {
    let Contexto { nombre, aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let leer = |d| aparato.config_leer(d, 4).con("leer la configuración PCI");
    // La dirección del BAR 2, que hace falta para la traducción del chip.
    let bar2 = (leer(0x18)? & 0xffff_fff0) | leer(0x1c)? << 32;
    aparato.bus_maestro(true).con("encender el bus maestro")?;
    let mac = Registros::bar(&aparato, 0, 0x3100)?;
    let ventana = Registros::bar(&aparato, 2, 0x1000)?;
    let chip = Chip::nuevo(mac, ventana, bar2)?;
    // Cada causa tiene su vector fijo.
    let vectores = Vectores::pedir(&aparato, &avisos, AVISO_IRQ, causa::VECTORES, causa::VECTORES)?;
    let dma = Dma::nuevo(&aparato, 64)?;
    let mut enlace = Enlace {
        md: Cldma::nuevo(&dma, true, &[CONTROL_MD.cola, MBIM.cola, AT.cola])?,
        ap: Cldma::nuevo(&dma, false, &[CONTROL_AP.cola])?,
        secuencias: [0; 4],
    };
    let mut dpmaif = Dpmaif::nuevo(&dma)?;
    // En el hilo que carga el módulo sí se puede esperar.
    let mut marcha = Marcha::quieta();
    marcha.empezar();
    let datos_listos = loop {
        match marcha.avanzar(&chip, &mut enlace, &mut dpmaif, &mut diario) {
            Paso::Arranco(datos) => break datos,
            Paso::Perdido(f) => return Err(f),
            Paso::Volcado => return Err(Fallo::protocolo("el módem arrancó en excepción")),
            Paso::Sigue => hilo::dormir(Duracion::desde_ms(5)),
        }
    };
    diario.anotar(format!("saludo hecho, {} interrupciones por {}", vectores.cantidad(), vectores.nombre()));
    Ok(Box::new(ModemT7xx {
        chip,
        enlace,
        dpmaif,
        vectores,
        aparato,
        bar2,
        diario,
        nombre,
        marcha,
        reinicio: None,
        datos_listos,
        activos: false,
        puertos: [VecDeque::new(), VecDeque::new()],
        parcial: Vec::new(),
        llegados: VecDeque::new(),
        proximo: monotonico().saturating_add(MIRAR_NS),
        caido: false,
        enviados: 0,
        recibidos: 0,
    }))
}

impl ModemT7xx {
    fn encolar(&mut self, puerto: usize, d: Vec<u8>) {
        if let Some(cola) = self.puertos.get_mut(puerto) {
            if cola.len() >= COLA_PUERTO {
                cola.pop_front();
            }
            cola.push_back(d);
        }
    }

    /// Junta los trozos de un mensaje MBIM según el largo de su cabecera.
    fn juntar(&mut self, d: &[u8]) -> bool {
        self.parcial.extend_from_slice(d);
        let mut completo = false;
        while self.parcial.len() >= 12 {
            let largo = palabra(&self.parcial, 4).unwrap_or(0) as usize;
            if !(12..=LARGO_MENSAJE).contains(&largo) {
                self.diario.anotar(format!("mensaje MBIM de {} bytes descartado", largo));
                self.parcial.clear();
                break;
            }
            if largo > self.parcial.len() {
                break;
            }
            let resto = self.parcial.split_off(largo);
            let entero = core::mem::replace(&mut self.parcial, resto);
            self.encolar(0, entero);
            completo = true;
        }
        completo
    }

    /// Deja de usar las colas y los datos.
    fn parar(&mut self) {
        if self.datos_listos {
            let _ = self.dpmaif.detener(&self.chip);
        }
        self.datos_listos = false;
        self.activos = false;
        self.parcial.clear();
        self.llegados.clear();
        for p in &mut self.puertos {
            p.clear();
        }
    }

    /// Un paso de lo que haya a medias.
    fn seguir(&mut self) -> Novedades {
        let mut n = Novedades::default();
        match self.marcha.avanzar(&self.chip, &mut self.enlace, &mut self.dpmaif, &mut self.diario) {
            Paso::Sigue => {
                self.proximo = self.proximo.min(monotonico().saturating_add(arranque::MIRAR_PASO));
            }
            Paso::Arranco(datos) => {
                self.datos_listos = datos;
                n.reiniciado = true;
            }
            Paso::Perdido(f) => {
                self.diario.avisar(format!("el módem no contesta: {}; se reinicia", f));
                self.caer(self.chip.reinicio_pedido().unwrap_or("_RST"));
            }
            Paso::Volcado => {
                self.diario.avisar("excepción volcada; se reinicia el módem");
                self.caer(self.chip.reinicio_pedido().unwrap_or("_RST"));
            }
        }
        n
    }

    /// Se da por caído para que la familia lo suelte y lo reinicie.
    fn caer(&mut self, metodo: &'static str) {
        self.reinicio = Some(metodo);
        self.caido = true;
    }

    fn mirar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if self.caido {
            return n;
        }
        if self.chip.ausente() {
            self.caido = true;
            return n;
        }
        if self.marcha.en_curso() {
            return self.seguir();
        }
        let avisos = self.chip.avisos();
        if avisos & d2h::EXCEPCION != 0 {
            self.parar();
            self.marcha.excepcion(&self.chip, &mut self.enlace, &mut self.diario);
            return n;
        }
        if avisos & d2h::SALUDO_MD != 0 {
            // Se reinició solo: saludar de nuevo.
            self.parar();
            self.marcha.empezar();
            return self.seguir();
        }
        for (canal, d) in self.enlace.recibir(&self.chip) {
            if canal == MBIM.entra {
                n.control |= self.juntar(&d);
            } else if canal == AT.entra {
                if !d.is_empty() {
                    self.encolar(1, d);
                    n.control = true;
                }
            } else if canal == CONTROL_MD.entra || canal == CONTROL_AP.entra {
                let ap = canal == CONTROL_AP.entra;
                match de_control(&d) {
                    Some((PUERTOS, _)) => {
                        if let Err(f) = self.enlace.mensaje(&self.chip, ap, PUERTOS, &[]) {
                            self.diario.anotar(f.texto);
                        }
                    }
                    Some((EXCEPCION_CONTROL, _)) => self.diario.avisar("el módem informó una excepción"),
                    _ => {}
                }
            }
        }
        if self.datos_listos {
            let mut llegados = Vec::new();
            if let Err(f) = self.dpmaif.recibir(&self.chip, &mut llegados) {
                self.diario.avisar(format!("el camino de datos se paró: {}", f));
                self.datos_listos = false;
            }
            if self.activos {
                self.llegados.extend(llegados);
                n.datos = !self.llegados.is_empty();
            }
        }
        n
    }

    fn pedir_sueno(&self, canal: u32, acuse: u32) -> Result<(), Fallo> {
        self.chip.acusar(acuse);
        self.chip.avisar(canal);
        espera::exigir("que el módem acepte el cambio de energía", 5_000_000, || self.chip.avisos() & acuse != 0)?;
        self.chip.acusar(acuse);
        Ok(())
    }
}

impl Comun for ModemT7xx {
    fn describir(&self) -> String {
        format!(
            "módem MediaTek T700, etapa {:#x}{}; {} paquetes enviados, {} recibidos, {} errores de datos",
            self.chip.estado_equipo(),
            if self.caido { ", caído" } else { "" },
            self.enviados,
            self.recibidos,
            self.dpmaif.errores,
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.caido
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for (canal, acuse) in [(h2d::DORMIR, d2h::DORMIDO), (h2d::DORMIR_AP, d2h::DORMIDO_AP)] {
            if let Err(f) = self.pedir_sueno(canal, acuse) {
                notas.push(f.texto);
            }
        }
        self.chip.callar();
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.chip.traducir(self.bar2)?;
        self.chip.preparar_interrupciones();
        let mut despierto = true;
        for (canal, acuse) in [(h2d::DESPERTAR, d2h::DESPIERTO), (h2d::DESPERTAR_AP, d2h::DESPIERTO_AP)] {
            despierto &= self.pedir_sueno(canal, acuse).is_ok();
        }
        if despierto {
            return Ok(Reanudacion { retomado: false, perdidas: 0, notas: vec![String::from("el módem despertó")] });
        }
        self.parar();
        self.caido = false;
        self.marcha.empezar();
        self.proximo = monotonico();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: vec![String::from("el módem perdió su estado: se saluda de nuevo")] })
    }
}

impl Drop for ModemT7xx {
    fn drop(&mut self) {
        // Antes de soltar la memoria, que el aparato deje de usarla.
        if self.datos_listos {
            let _ = self.dpmaif.detener(&self.chip);
        }
        let _ = self.enlace.md.detener(&self.chip);
        let _ = self.enlace.ap.detener(&self.chip);
        self.chip.callar();
        let _ = self.aparato.bus_maestro(false);
    }
}

impl ControladorModem for ModemT7xx {
    fn modelo(&self) -> String {
        String::from("MediaTek T700 (FM350) por PCIe")
    }

    fn ubicacion(&self) -> String {
        self.nombre.clone()
    }

    fn identificador(&self) -> (u16, u16) {
        (0x14c3, 0x4d75)
    }

    fn puertos(&self) -> Vec<PuertoControl> {
        vec![
            PuertoControl { habla: Habla::Mbim, nombre: String::from("canal MBIM"), maximo: MAXIMO_CONTROL },
            PuertoControl { habla: Habla::At, nombre: String::from("canal AT"), maximo: MAXIMO_CONTROL },
        ]
    }

    fn escribir(&mut self, puerto: usize, datos: &[u8]) -> Result<(), Fallo> {
        let (canal, seq) = match puerto {
            0 => (MBIM, SEQ_MBIM),
            1 => (AT, SEQ_AT),
            _ => return Err(Fallo::nuevo(Causa::Argumento, "no hay ese puerto")),
        };
        if datos.len() > MAXIMO_CONTROL {
            return Err(Fallo::nuevo(Causa::Argumento, "mensaje más largo que el canal"));
        }
        if self.enlace.enviar(&self.chip, canal, seq, 0, datos)? {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::Lleno, "el canal del módem está lleno"))
        }
    }

    fn leer(&mut self, puerto: usize) -> Result<Option<Vec<u8>>, Fallo> {
        if self.caido {
            return Err(Fallo::ausente("leer del módem"));
        }
        Ok(self.puertos.get_mut(puerto).and_then(VecDeque::pop_front))
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let Some(c) = numero.checked_sub(AVISO_IRQ).filter(|&v| v < causa::VECTORES) else {
            return Novedades::default();
        };
        self.chip.atendida(c);
        if c == causa::REINICIO {
            self.chip.apagar_aviso_reinicio();
            if let Some(metodo) = self.chip.reinicio_pedido() {
                self.diario.avisar("el módem pidió que se le reinicie");
                self.parar();
                self.caer(metodo);
            }
        }
        let n = self.mirar();
        self.chip.habilitar_causa(c);
        if let Err(f) = self.vectores.confirmar(c) {
            self.diario.anotar(format!("no se pudo confirmar la interrupción: {}", f.texto));
        }
        n
    }

    fn proximo_plazo(&self) -> i64 {
        self.proximo
    }

    fn reiniciar_aparato(&mut self) -> Result<(), Fallo> {
        self.parar();
        self.caer("_RST");
        Ok(())
    }

    fn reinicio_fisico(&self) -> Option<&'static str> {
        self.reinicio
    }

    fn vencer(&mut self) -> Novedades {
        self.proximo = monotonico().saturating_add(MIRAR_NS);
        self.mirar()
    }

    fn datos(&self) -> Option<OfertaDatos> {
        self.datos_listos.then_some(OfertaDatos {
            qmap: 0,
            max_descarga: 32768,
            max_datagramas: 32,
            enlace: 3,
            interfaz: 0,
            sesiones: 8,
            mtu: 1500,
        })
    }

    fn activar_datos(&mut self, _qmap: u8, _max_descarga: u32) -> Result<(), Fallo> {
        if !self.datos_listos {
            return Err(Fallo::no_soportado("datos: el camino de datos no arrancó"));
        }
        self.activos = true;
        Ok(())
    }

    fn desactivar_datos(&mut self) {
        self.activos = false;
        self.llegados.clear();
    }

    fn enviar_ip(&mut self, sesion: u8, paquetes: &[&[u8]]) -> Result<usize, Fallo> {
        if !self.activos {
            return Ok(0);
        }
        let mut n = 0;
        for p in paquetes {
            if p.is_empty() || p.len() > 1500 {
                self.diario.anotar(format!("paquete de {} bytes descartado", p.len()));
            } else if !self.dpmaif.enviar(&self.chip, sesion, p)? {
                break;
            } else {
                self.enviados = self.enviados.saturating_add(1);
            }
            n += 1;
        }
        Ok(n)
    }

    fn recibir_ip(&mut self) -> Vec<(u8, Vec<u8>)> {
        self.recibidos = self.recibidos.saturating_add(self.llegados.len() as u64);
        self.llegados.drain(..).collect()
    }
}
