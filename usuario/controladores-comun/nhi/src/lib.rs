//! La interfaz de anfitrión USB4 (NHI), común a los módulos de la familia
//! `thunderbolt`: anillos de control y de datos, interrupciones, el buzón del
//! firmware de Intel y la energía de los integrados.
//!
//! Los registros son los mismos en todos los chips; lo que cambia está en
//! `Perfil`, que da cada módulo.
//!
//! La interrupción solo dice que mires los anillos: lo que llegó se lee de los
//! descriptores, así que un aviso de más o compartido no molesta.

#![no_std]

extern crate alloc;

mod cola;
mod registros;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use biblioteca::interfaz::{ModoInterrupcion, Paquete};
use biblioteca::manija::Aparato;
use controlador::familias::thunderbolt::{
    ControladorThunderbolt, DialectoFirmware, Dormida, EstadoFirmware, InformacionNhi, MarcaTrama, ModoFirmware, NovedadesNhi,
    OrdenFirmware, Recepcion, Reanudacion, TRAMA_CONTROL_MAXIMA, TRAMA_DATOS_MAXIMA, TramaControl,
};
use controlador::familias::Comun;
use controlador::pci::{Capacidades, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, espera};

use cola::Cola;
use registros as r;
use registros::integrado as i;

/// Tramas del anillo de control en cada sentido.
const ENTRADAS_CONTROL: usize = 16;
/// Lo más grande que se abre un anillo de datos.
const ENTRADAS_MAXIMAS: u32 = 1024;
/// Vectores MSI-X: con menos no vale la pena y se usa MSI.
const VECTORES_MINIMOS: u32 = 6;
const VECTORES_MAXIMOS: u32 = 16;
/// 128 µs entre interrupciones de un vector.
const RITMO: u32 = 128_000 / 256;
const PLAZO_CORREO_US: u64 = 500_000;

/// Lo que distingue a un chip de otro.
#[derive(Clone, Debug)]
pub struct Perfil {
    pub chip: String,
    /// Limpia los avisos al leerlos y se le pide por el registro de Intel.
    pub intel: bool,
    /// Dentro del procesador: hay que encenderlo por su configuración PCI.
    pub integrado: bool,
    pub firmware: DialectoFirmware,
}

#[derive(Clone, Copy, Debug, Default)]
struct Contadores {
    control_enviadas: u64,
    control_recibidas: u64,
    datos_enviados: u64,
    datos_recibidos: u64,
    desbordes: u64,
    interrupciones: u64,
}

struct Nhi {
    diario: Vec<String>,
    perfil: Perfil,
    info: InformacionNhi,
    registros: Registros,
    // El orden importa al soltar: los vectores y la memoria DMA después de que
    // `Drop` detuvo al chip, y el aparato al final.
    vectores: Vectores,
    envio: Vec<Option<Cola>>,
    recepcion: Vec<Option<Cola>>,
    dma: Dma,
    aparato: Aparato,
    dormida: Dormida,
    suspendido: bool,
    contadores: Contadores,
}

/// Arranca el NHI del contexto con lo que dice su perfil. Es lo que hace la
/// función `iniciar` de cada módulo.
pub fn arrancar(contexto: Contexto, perfil: Perfil) -> Result<Box<dyn ControladorThunderbolt>, Fallo> {
    let Contexto { aparato, identidad, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    diario.anotar(format!("{} ({})", perfil.chip, identidad.describir()));

    let (fabricante, dispositivo) = {
        let config = Capacidades::de(&aparato);
        if config.despertar()? {
            diario.anotar("estaba en ahorro y se pasó a D0");
        }
        (config.leer16(0)?, config.leer16(2)?)
    };
    if fabricante == 0xFFFF {
        return Err(Fallo::ausente(&perfil.chip));
    }
    let registros = Registros::bar(&aparato, 0, r::LARGO)?;
    let capacidades = registros.leer32(r::CAPACIDADES);
    let anillos = capacidades & 0x3FF;
    if capacidades == u32::MAX || anillos < 1 {
        return Err(Fallo::protocolo(format!("{}: sus capacidades leen {:#010x}", perfil.chip, capacidades)));
    }
    // Los índices de los anillos tienen que caber entre su base y la siguiente.
    let anillos = anillos.min(((r::OPCIONES_RECEPCION - r::OPCIONES_ENVIO) / 32) as u32);
    let v2 = (capacidades >> 16) & 0xFF >= r::VERSION_2;
    diario.anotar(format!("interfaz de anfitrión versión {}, {} anillos (capacidades {:#010x})", if v2 { 2 } else { 1 }, anillos, capacidades));

    let mut reiniciado = false;
    if v2 {
        registros.escribir32(r::REINICIO, r::REINICIAR_ANFITRION);
        espera::pausa_ms(100);
        reiniciado = espera::hasta(500_000, || registros.leer32(r::REINICIO) & r::REINICIAR_ANFITRION == 0);
        if reiniciado {
            diario.anotar("enrutador del equipo reiniciado");
        } else {
            diario.avisar("el enrutador del equipo no terminó de reiniciarse en medio segundo; se sigue como está");
        }
    }

    apagar_interrupciones(&registros, anillos, perfil.intel);
    let vectores = Vectores::pedir_de(&aparato, &avisos, 0, VECTORES_MAXIMOS, VECTORES_MINIMOS, &[ModoInterrupcion::MsiX])
        .or_else(|_| Vectores::pedir_de(&aparato, &avisos, 0, 1, 1, &[ModoInterrupcion::Msi, ModoInterrupcion::Linea]))?;
    diario.anotar(format!("{} vectores {}", vectores.cantidad(), vectores.nombre()));
    let dma = Dma::nuevo(&aparato, 64)?;
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;

    let info = InformacionNhi {
        chip: perfil.chip.clone(),
        fabricante,
        dispositivo,
        anillos,
        version: if v2 { 2 } else { 1 },
        control_de_flujo: true,
        firmware: perfil.firmware,
        integrado: perfil.integrado,
        identificador: None,
        reiniciado,
    };
    let mut nhi = Nhi {
        diario: Vec::new(),
        perfil,
        info,
        registros,
        vectores,
        envio: (0..anillos).map(|_| None).collect(),
        recepcion: (0..anillos).map(|_| None).collect(),
        dma,
        aparato,
        dormida: Dormida::default(),
        suspendido: false,
        contadores: Contadores::default(),
    };
    nhi.preparar()?;
    if nhi.perfil.integrado {
        let config = Capacidades::de(&nhi.aparato);
        let bajo = config.leer32(i::IDENTIFICADOR_BAJO)?;
        let alto = config.leer32(i::IDENTIFICADOR_ALTO)?;
        nhi.info.identificador = Some(u64::from(alto) << 32 | u64::from(bajo));
        diario.anotar("energía del integrado encendida y su firmware listo");
    }
    let mut envio = Cola::nueva(&nhi.dma, ENTRADAS_CONTROL, TRAMA_CONTROL_MAXIMA)?;
    envio.cruda = true;
    envio.avisa = false;
    nhi.poner_envio(0, envio)?;
    let mut recepcion = Cola::nueva(&nhi.dma, ENTRADAS_CONTROL, TRAMA_CONTROL_MAXIMA)?;
    recepcion.cruda = true;
    recepcion.mascaras = (0xFFFF, 0xFFFF);
    nhi.poner_recepcion(0, recepcion)?;
    diario.anotar("anillo de control en marcha");
    nhi.diario = diario.lineas().to_vec();
    Ok(Box::new(nhi))
}

/// Ninguna interrupción habilitada ni pendiente.
fn apagar_interrupciones(registros: &Registros, anillos: u32, intel: bool) {
    for n in 0..(2 * anillos as usize).div_ceil(32) {
        if intel {
            registros.escribir32(r::HABILITADAS + 4 * n, 0);
        } else {
            registros.escribir32(r::DESHABILITAR + 4 * n, u32::MAX);
        }
    }
    for n in 0..(3 * anillos as usize).div_ceil(32) {
        if intel {
            registros.leer32(r::AVISARON + 4 * n);
        } else {
            registros.escribir32(r::LIMPIAR_AVISOS + 4 * n, u32::MAX);
        }
    }
}

impl Nhi {
    /// Lo que hay que dejar puesto al arrancar y al despertar, antes de los
    /// anillos.
    fn preparar(&mut self) -> Result<(), Fallo> {
        if self.perfil.integrado {
            self.energia(true)?;
            let config = Capacidades::de(&self.aparato);
            let maxima = config.leer32(i::LATENCIA_MAXIMA)? & 0xFFFF;
            config.escribir32(i::LATENCIA, maxima << 16 | maxima)?;
        }
        for v in 0..VECTORES_MAXIMOS as usize {
            self.registros.escribir32(r::RITMO + 4 * v, RITMO);
        }
        Ok(())
    }

    /// Enciende o suelta la energía de un integrado. Al encender espera a que su
    /// firmware diga que está listo (un segundo).
    fn energia(&self, encender: bool) -> Result<(), Fallo> {
        let config = Capacidades::de(&self.aparato);
        let mut valor = config.leer32(i::ENERGIA)?;
        if encender {
            valor = valor & !i::ESPERA_DMA | i::ESPERA_DMA_VALOR | i::FORZAR_ENERGIA;
        } else {
            valor &= !i::FORZAR_ENERGIA;
        }
        config.escribir32(i::ENERGIA, valor)?;
        if !encender {
            return Ok(());
        }
        let mut error = None;
        for _ in 0..350 {
            match config.leer32(i::LISTO) {
                Ok(v) if v & i::LISTO_BIT != 0 => return Ok(()),
                Ok(_) => {}
                Err(f) => error = Some(f),
            }
            espera::pausa_ms(3);
        }
        Err(error.unwrap_or_else(|| Fallo::plazo("el firmware del Thunderbolt integrado al encenderlo")))
    }

    /// Una orden al controlador de enlace de un integrado, por su configuración.
    fn enlace_orden(&self, orden: u32) -> Result<(), Fallo> {
        let config = Capacidades::de(&self.aparato);
        config.escribir32(i::ENLACE_ORDEN, orden << 1 | i::ENLACE_VALIDA)?;
        for _ in 0..500 {
            if config.leer32(i::ENLACE_HECHO)? & 1 != 0 {
                return config.escribir32(i::ENLACE_ORDEN, 0);
            }
            espera::pausa_ms(1);
        }
        Err(Fallo::plazo(&format!("la orden {:#x} al controlador de enlace", orden)))
    }

    /// El lugar de un anillo en los mapas de bits: envío y después recepción.
    fn bit(&self, anillo: u32, envio: bool) -> usize {
        anillo as usize + if envio { 0 } else { self.info.anillos as usize }
    }

    fn interrupcion(&self, anillo: u32, envio: bool, vector: u32, encender: bool) {
        let bit = self.bit(anillo, envio);
        if self.vectores.modo() == ModoInterrupcion::MsiX {
            let (limpieza, varios) = (
                if self.perfil.intel { r::LIMPIEZA_SOLA_INTEL } else { r::SIN_LIMPIEZA_SOLA },
                self.registros.leer32(r::VARIOS),
            );
            if varios & limpieza == 0 {
                self.registros.escribir32(r::VARIOS, varios | limpieza);
            }
            let (registro, desde) = (r::VECTOR + bit / 8 * 4, (bit % 8 * 4) as u32);
            let puesto = if encender { (vector & 0xF) << desde } else { 0 };
            self.registros.cambiar32(registro, 0xF << desde, puesto);
        }
        let (palabra, mascara) = (bit / 32 * 4, 1u32 << (bit % 32));
        if encender {
            self.registros.cambiar32(r::HABILITADAS + palabra, 0, mascara);
        } else if self.perfil.intel {
            self.registros.cambiar32(r::HABILITADAS + palabra, mascara, 0);
        } else {
            self.registros.escribir32(r::DESHABILITAR + palabra, mascara);
        }
    }

    /// Un vector para un anillo de datos: el de control tiene el suyo mientras
    /// haya más de uno.
    fn vector_para(&self, anillo: u32, envio: bool) -> u32 {
        let cuantos = self.vectores.cantidad();
        if anillo == 0 || cuantos < 2 {
            return 0;
        }
        1 + (2 * (anillo - 1) + u32::from(!envio)) % (cuantos - 1)
    }

    fn encender_anillo(&mut self, anillo: u32, envio: bool) {
        let vector = self.vector_para(anillo, envio);
        let n = anillo as usize;
        let lugar = if envio { self.envio.get_mut(n) } else { self.recepcion.get_mut(n) };
        let Some(Some(cola)) = lugar else { return };
        cola.vector = vector;
        let (base, opciones) = if envio { (r::ENVIO, r::OPCIONES_ENVIO) } else { (r::RECEPCION, r::OPCIONES_RECEPCION) };
        let (base, opciones) = (base + n * 16, opciones + n * 32);
        let medida = cola.entradas() as u32;
        let mut banderas = r::ENCENDIDO | if cola.cruda { r::CRUDO } else { 0 };
        self.registros.escribir64_partido(base, cola.descriptores.bus());
        if envio {
            self.registros.escribir32(base + r::MEDIDA, medida);
            self.registros.escribir32(opciones + r::OPCION_MARCAS, 0);
        } else {
            // 0 quiere decir tramas de una página.
            let trama = if cola.cruda { TRAMA_CONTROL_MAXIMA as u32 } else { 0 };
            self.registros.escribir32(base + r::MEDIDA, trama << 16 | medida);
            let (comienzos, finales) = cola.mascaras;
            self.registros.escribir32(opciones + r::OPCION_MARCAS, u32::from(comienzos) << 16 | u32::from(finales));
        }
        self.registros.escribir32(opciones, banderas);
        if let Some(por) = cola.flujo {
            banderas |= r::FLUJO;
            if !envio {
                banderas |= por << r::FLUJO_DESDE & r::FLUJO_MASCARA;
            }
            self.registros.escribir32(opciones, banderas);
        }
        let avisa = cola.avisa;
        if avisa {
            self.interrupcion(anillo, envio, vector, true);
        }
    }

    /// Detiene un anillo; lo que tuviera en curso se pierde y se cuenta.
    fn apagar_anillo(&mut self, anillo: u32, envio: bool) -> usize {
        let n = anillo as usize;
        let avisa = match if envio { self.envio.get(n) } else { self.recepcion.get(n) } {
            Some(Some(cola)) => cola.avisa,
            _ => return 0,
        };
        if !self.ausente() {
            if avisa {
                self.interrupcion(anillo, envio, 0, false);
            }
            let (base, opciones) = if envio { (r::ENVIO, r::OPCIONES_ENVIO) } else { (r::RECEPCION, r::OPCIONES_RECEPCION) };
            let (base, opciones) = (base + n * 16, opciones + n * 32);
            self.registros.escribir32(opciones, 0);
            self.registros.escribir64_partido(base, 0);
            self.registros.escribir32(base + r::INDICES, 0);
            self.registros.escribir32(base + r::MEDIDA, 0);
            // Que las escrituras lleguen antes de tocar su memoria.
            self.registros.asentar(r::CAPACIDADES);
        }
        match if envio { self.envio.get_mut(n) } else { self.recepcion.get_mut(n) } {
            Some(Some(cola)) => {
                let en_uso = cola.vaciar();
                // En recepción lo entregado son búferes vacíos, no trabajo.
                if envio { en_uso } else { 0 }
            }
            _ => 0,
        }
    }

    fn contar_envio(&self, anillo: usize, cabeza: usize) {
        self.registros.escribir32(r::ENVIO + anillo * 16 + r::INDICES, (cabeza as u32) << 16);
    }

    fn contar_recepcion(&self, anillo: usize, cabeza: usize) {
        self.registros.escribir32(r::RECEPCION + anillo * 16 + r::INDICES, cabeza as u32);
    }

    fn reponer(&mut self, anillo: usize) -> Result<(), Fallo> {
        let Some(Some(cola)) = self.recepcion.get_mut(anillo) else { return Ok(()) };
        if cola.llenar()? {
            let cabeza = cola.anillo.cabeza();
            self.contar_recepcion(anillo, cabeza);
        }
        Ok(())
    }

    fn poner_envio(&mut self, anillo: u32, cola: Cola) -> Result<(), Fallo> {
        match self.envio.get_mut(anillo as usize) {
            Some(lugar) => *lugar = Some(cola),
            None => return Err(Fallo::protocolo(format!("no existe el anillo de envío {}", anillo))),
        }
        self.encender_anillo(anillo, true);
        Ok(())
    }

    fn poner_recepcion(&mut self, anillo: u32, cola: Cola) -> Result<(), Fallo> {
        match self.recepcion.get_mut(anillo as usize) {
            Some(lugar) => *lugar = Some(cola),
            None => return Err(Fallo::protocolo(format!("no existe el anillo de recepción {}", anillo))),
        }
        self.encender_anillo(anillo, false);
        self.reponer(anillo as usize)
    }

    fn vivo(&self) -> Result<(), Fallo> {
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el NHI está quieto por una suspensión"));
        }
        if self.ausente() {
            return Err(Fallo::ausente(&self.perfil.chip));
        }
        Ok(())
    }

    fn detener(&mut self) -> usize {
        let mut perdidas = 0usize;
        for n in 0..self.info.anillos {
            perdidas += self.apagar_anillo(n, true);
            self.apagar_anillo(n, false);
        }
        if !self.ausente() {
            apagar_interrupciones(&self.registros, self.info.anillos, self.perfil.intel);
        }
        perdidas
    }

    fn correo(&mut self, orden: u32, dato: u32) -> Result<(), Fallo> {
        self.vivo()?;
        if self.perfil.firmware == DialectoFirmware::Ninguno {
            return Err(Fallo::no_soportado("las órdenes al firmware"));
        }
        self.registros.escribir32(r::CORREO_DATO, dato);
        self.registros.cambiar32(r::CORREO_ORDEN, 0xFF | r::CORREO_ERROR, r::CORREO_PEDIR | orden & 0xFF);
        let que = format!("el firmware con la orden {:#04x}", orden);
        let estado = espera::bits(&que, PLAZO_CORREO_US, r::CORREO_PEDIR, 0, || self.registros.leer32(r::CORREO_ORDEN))?;
        if estado & r::CORREO_ERROR != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("{} respondió un error ({:#010x})", que, estado)));
        }
        Ok(())
    }

    /// Lo propio de un integrado antes de dormir.
    fn dormir_integrado(&self) -> Result<&'static str, Fallo> {
        let Dormida { hay_conectados, por_firmware, profunda, despertar } = self.dormida;
        if profunda {
            if !por_firmware {
                return Ok("la energía la quita el firmware del equipo");
            }
            self.enlace_orden(if despertar { i::A_DORMIR } else { i::A_DORMIR_SIN_DESPERTAR })?;
            return Ok("se avisó al controlador de enlace que el equipo duerme");
        }
        if hay_conectados {
            return Ok("sigue con energía porque hay aparatos conectados");
        }
        if por_firmware {
            self.enlace_orden(i::PREPARAR_REINICIO)?;
        }
        self.energia(false)?;
        Ok("se soltó su energía")
    }
}

impl Comun for Nhi {
    fn describir(&self) -> String {
        let mut t = String::new();
        let n = &self.info;
        let _ = writeln!(
            t,
            "{} {:04x}:{:04x}, interfaz v{}, {} anillos, {} vectores {}{}",
            n.chip,
            n.fabricante,
            n.dispositivo,
            n.version,
            n.anillos,
            self.vectores.cantidad(),
            self.vectores.nombre(),
            if n.integrado { ", integrado" } else { "" }
        );
        if self.ausente() {
            let _ = writeln!(t, "el chip no responde");
            return t;
        }
        let _ = writeln!(
            t,
            "capacidades {:#010x}, varios {:#010x}, firmware {:#010x} ({:?})",
            self.registros.leer32(r::CAPACIDADES),
            self.registros.leer32(r::VARIOS),
            self.registros.leer32(r::FIRMWARE),
            n.firmware
        );
        for (nombre, colas, base) in [("envío", &self.envio, r::ENVIO), ("recepción", &self.recepcion, r::RECEPCION)] {
            for (n, cola) in colas.iter().enumerate() {
                if let Some(c) = cola {
                    let _ = writeln!(
                        t,
                        "anillo {} de {}: {} de {} en uso, vector {}, índices {:#010x}{}",
                        n,
                        nombre,
                        c.anillo.en_uso(),
                        c.entradas(),
                        c.vector,
                        self.registros.leer32(base + n * 16 + r::INDICES),
                        if c.flujo.is_some() { ", con control de flujo" } else { "" }
                    );
                }
            }
        }
        let c = &self.contadores;
        let _ = write!(
            t,
            "control: {} enviadas y {} recibidas; datos: {} enviadas y {} recibidas; {} desbordes; {} interrupciones",
            c.control_enviadas, c.control_recibidas, c.datos_enviados, c.datos_recibidos, c.desbordes, c.interrupciones
        );
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.clone()
    }

    fn ausente(&self) -> bool {
        self.registros.ausente(r::CAPACIDADES)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.suspendido {
            return notas;
        }
        if self.ausente() {
            notas.push(String::from("el chip ya no respondía al dormir"));
        } else {
            let perdidas = self.detener();
            notas.push(format!("anillos detenidos, {} tramas sin salir", perdidas));
            if self.perfil.integrado {
                notas.push(match self.dormir_integrado() {
                    Ok(hecho) => String::from(hecho),
                    Err(f) => format!("al dormir el integrado: {}", f),
                });
            }
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            notas.push(format!("no se pudo apagar el bus maestro: {}", e.nombre()));
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut resultado = Reanudacion::default();
        if !self.suspendido {
            return Ok(resultado);
        }
        let leido = Capacidades::de(&self.aparato).leer16(2)?;
        if leido != self.info.dispositivo {
            return Err(Fallo::ausente(&format!("{} al despertar (su identificador lee {:#06x})", self.perfil.chip, leido)));
        }
        Capacidades::de(&self.aparato).despertar()?;
        self.aparato.bus_maestro(true).con("AparatoBusMaestro al despertar")?;
        if self.ausente() {
            return Err(Fallo::ausente(&format!("{} al despertar", self.perfil.chip)));
        }
        apagar_interrupciones(&self.registros, self.info.anillos, self.perfil.intel);
        self.preparar()?;
        self.suspendido = false;
        // Todos los anillos vuelven vacíos: lo que hubiera en curso se perdió.
        for n in 0..self.info.anillos {
            self.encender_anillo(n, true);
            self.encender_anillo(n, false);
            self.reponer(n as usize)?;
        }
        resultado.retomado = true;
        resultado.notas.push(String::from("interrupciones y anillos puestos de nuevo"));
        Ok(resultado)
    }
}

impl ControladorThunderbolt for Nhi {
    fn informacion(&self) -> InformacionNhi {
        self.info.clone()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> NovedadesNhi {
        let mut novedades = NovedadesNhi::default();
        self.contadores.interrupciones = self.contadores.interrupciones.wrapping_add(1);
        if !self.suspendido && !self.ausente() {
            self.apagar_causa(numero, &mut novedades);
        }
        // Con la causa ya limpia: lo que llegue desde aquí vuelve a disparar, y lo
        // que ya llegó está en los descriptores que se miran después.
        if let Err(f) = self.vectores.confirmar(numero) {
            biblioteca::eprintln!("nhi: {}: {}", self.perfil.chip, f);
        }
        if self.suspendido {
            return novedades;
        }
        for (n, cola) in self.recepcion.iter().enumerate() {
            if cola.as_ref().is_some_and(|c| c.hay()) {
                if n == 0 {
                    novedades.control = true;
                } else {
                    novedades.recepcion.push(n as u32);
                }
            }
        }
        for (n, cola) in self.envio.iter_mut().enumerate().skip(1) {
            if cola.as_mut().is_some_and(|c| c.recuperar() != 0) {
                novedades.envio.push(n as u32);
            }
        }
        novedades
    }

    fn control_enviar(&mut self, tipo: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.vivo()?;
        let Some(Some(cola)) = self.envio.get_mut(0) else {
            return Err(Fallo::protocolo("el anillo de control no está abierto"));
        };
        cola.recuperar();
        cola.poner(tipo, tipo, datos).map_err(|f| f.en("el anillo de control"))?;
        let cabeza = cola.anillo.cabeza();
        self.contar_envio(0, cabeza);
        self.contadores.control_enviadas = self.contadores.control_enviadas.wrapping_add(1);
        Ok(())
    }

    fn control_recibir(&mut self) -> Option<TramaControl> {
        if self.suspendido {
            return None;
        }
        let mut datos = Vec::new();
        let marca = match self.recepcion.get_mut(0) {
            Some(Some(cola)) => cola.recibir(&mut datos)?,
            _ => return None,
        };
        if let Err(f) = self.reponer(0) {
            biblioteca::eprintln!("nhi: {}: al reponer el anillo de control: {}", self.perfil.chip, f);
        }
        self.contadores.control_recibidas = self.contadores.control_recibidas.wrapping_add(1);
        Some(TramaControl { tipo: marca.fin, datos })
    }

    fn abrir_envio(&mut self, entradas: u32, control_de_flujo: bool) -> Result<u32, Fallo> {
        self.vivo()?;
        let anillo = libre(&self.envio).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no queda ningún anillo de envío"))?;
        let mut cola = Cola::nueva(&self.dma, medida(entradas)?, TRAMA_DATOS_MAXIMA)?;
        cola.flujo = control_de_flujo.then_some(anillo);
        self.poner_envio(anillo, cola)?;
        Ok(anillo)
    }

    fn abrir_recepcion(&mut self, como: &Recepcion) -> Result<u32, Fallo> {
        self.vivo()?;
        let anillo = libre(&self.recepcion).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no queda ningún anillo de recepción"))?;
        let mut cola = Cola::nueva(&self.dma, medida(como.entradas)?, TRAMA_DATOS_MAXIMA)?;
        cola.mascaras = (como.comienzos, como.finales);
        cola.flujo = como.flujo_por;
        self.poner_recepcion(anillo, cola)?;
        Ok(anillo)
    }

    fn cerrar_envio(&mut self, anillo: u32) {
        if anillo != 0 {
            self.apagar_anillo(anillo, true);
            if let Some(lugar) = self.envio.get_mut(anillo as usize) {
                *lugar = None;
            }
        }
    }

    fn cerrar_recepcion(&mut self, anillo: u32) {
        if anillo != 0 {
            self.apagar_anillo(anillo, false);
            if let Some(lugar) = self.recepcion.get_mut(anillo as usize) {
                *lugar = None;
            }
        }
    }

    fn lugar(&mut self, anillo: u32) -> usize {
        match self.envio.get_mut(anillo as usize) {
            Some(Some(cola)) if anillo != 0 => {
                cola.recuperar();
                cola.anillo.libres()
            }
            _ => 0,
        }
    }

    fn enviar(&mut self, anillo: u32, comienzo: u8, fin: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.vivo()?;
        let cola = match self.envio.get_mut(anillo as usize) {
            Some(Some(cola)) if anillo != 0 => cola,
            _ => return Err(Fallo::nuevo(Causa::Argumento, format!("el anillo de envío {} no está abierto", anillo))),
        };
        cola.recuperar();
        cola.poner(comienzo, fin, datos)?;
        let cabeza = cola.anillo.cabeza();
        self.contar_envio(anillo as usize, cabeza);
        self.contadores.datos_enviados = self.contadores.datos_enviados.wrapping_add(1);
        Ok(())
    }

    fn recibir(&mut self, anillo: u32, destino: &mut Vec<u8>) -> Option<MarcaTrama> {
        if anillo == 0 || self.suspendido {
            return None;
        }
        let marca = match self.recepcion.get_mut(anillo as usize) {
            Some(Some(cola)) => cola.recibir(destino)?,
            _ => return None,
        };
        if let Err(f) = self.reponer(anillo as usize) {
            biblioteca::eprintln!("nhi: {}: al reponer el anillo {}: {}", self.perfil.chip, anillo, f);
        }
        self.contadores.datos_recibidos = self.contadores.datos_recibidos.wrapping_add(1);
        Some(marca)
    }

    fn firmware_estado(&self) -> EstadoFirmware {
        if self.perfil.firmware == DialectoFirmware::Ninguno || self.ausente() {
            return EstadoFirmware::default();
        }
        let estado = self.registros.leer32(r::FIRMWARE);
        EstadoFirmware { corriendo: estado & r::FIRMWARE_CORRE != 0, comprobado: estado & r::FIRMWARE_COMPROBADO != 0 }
    }

    fn firmware_modo(&self) -> Result<ModoFirmware, Fallo> {
        self.vivo()?;
        if self.perfil.firmware == DialectoFirmware::Ninguno {
            return Err(Fallo::no_soportado("el modo del firmware"));
        }
        Ok(match (self.registros.leer32(r::CORREO_SALIDA) >> 8) & 0xF {
            0 => ModoFirmware::Seguro,
            1 => ModoFirmware::Comprobacion,
            2 => ModoFirmware::Extremo,
            3 => ModoFirmware::Administrador,
            otro => ModoFirmware::Otro(otro as u8),
        })
    }

    fn firmware_orden(&mut self, orden: OrdenFirmware, dato: u32) -> Result<(), Fallo> {
        let codigo = match orden {
            OrdenFirmware::GuardarAparatos => 0x05,
            OrdenFirmware::SoltarPcie => 0x06,
            OrdenFirmware::ControladorSeVa => 0x07,
            OrdenFirmware::CortarPuerto(0) => 0x10,
            OrdenFirmware::CortarPuerto(_) => 0x11,
            OrdenFirmware::AdmitirTodos => 0x23,
        };
        self.correo(codigo, dato)
    }

    fn anunciar_dormida(&mut self, como: Dormida) {
        self.dormida = como;
    }
}

impl Nhi {
    /// Limpia en el chip lo que disparó el vector `numero`.
    fn apagar_causa(&mut self, numero: u32, novedades: &mut NovedadesNhi) {
        let anillos = self.info.anillos as usize;
        if self.vectores.modo() == ModoInterrupcion::MsiX {
            if self.perfil.intel {
                // Se limpia sola al disparar.
                return;
            }
            for (envio, colas) in [(true, &self.envio), (false, &self.recepcion)] {
                for (n, cola) in colas.iter().enumerate() {
                    if cola.as_ref().is_some_and(|c| c.vector == numero) {
                        let bit = n + if envio { 0 } else { anillos };
                        self.registros.escribir32(r::LIMPIAR_AVISOS + bit / 32 * 4, 1 << (bit % 32));
                    }
                }
            }
            return;
        }
        // Un solo vector para todo: leer los avisos los limpia y además dice qué
        // anillos se quedaron sin lugar.
        for palabra in 0..(3 * anillos).div_ceil(32) {
            let avisos = self.registros.leer32(r::AVISARON + 4 * palabra);
            for b in 0..32 {
                let bit = palabra * 32 + b;
                if avisos & (1 << b) != 0 && bit >= 2 * anillos && bit < 3 * anillos {
                    novedades.desbordes.push((bit - 2 * anillos) as u32);
                    self.contadores.desbordes = self.contadores.desbordes.wrapping_add(1);
                }
            }
        }
    }
}

impl Drop for Nhi {
    fn drop(&mut self) {
        if !self.suspendido && !self.ausente() {
            self.detener();
            if self.perfil.integrado {
                if let Err(f) = self.energia(false) {
                    biblioteca::eprintln!("nhi: {}: al soltar su energía: {}", self.perfil.chip, f);
                }
            }
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            biblioteca::eprintln!("nhi: {}: no se pudo apagar el bus maestro: {}", self.perfil.chip, e.nombre());
        }
    }
}

/// El primer anillo de datos sin usar; el 0 es el de control.
fn libre(colas: &[Option<Cola>]) -> Option<u32> {
    colas.iter().enumerate().skip(1).find(|(_, c)| c.is_none()).map(|(n, _)| n as u32)
}

fn medida(entradas: u32) -> Result<usize, Fallo> {
    if !(2..=ENTRADAS_MAXIMAS).contains(&entradas) {
        return Err(Fallo::nuevo(Causa::Argumento, format!("un anillo de {} tramas (de 2 a {})", entradas, ENTRADAS_MAXIMAS)));
    }
    Ok(entradas as usize)
}
