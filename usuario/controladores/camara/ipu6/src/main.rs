//! El bloque de imagen IPU6 de Intel (Tiger Lake a Meteor Lake) y sus
//! sucesores IPU7 e IPU7.5 (Lunar y Panther Lake, en `siete`): capturan los
//! cuadros crudos de un sensor por CSI-2 con su subsistema de entrada. Del
//! subsistema de proceso solo se usa la parte que deja autenticar el firmware.
//! La imagen la arma el servicio.

#![no_std]
#![no_main]

extern crate alloc;

mod colas;
mod contrafuerte;
mod cpd;
mod entrada;
mod mmu;
mod receptor;
mod siete;
mod tablas;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::interfaz::{ModoInterrupcion, Paquete, mapeo};
use biblioteca::tiempo::monotonico;
use controlador::familias::camara::{
    Abierto, Bufer, Camara, ControladorCamara, Empaquetado, Formato, ModoSensor, Receptor, Suceso,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::dma::Fijada;
use controlador::pci::{Capacidades, Dma, Registros, Tramos, Vectores};
use controlador::{Causa, Con, Contexto, Fallo, Regla};

use contrafuerte::Subsistema;
use entrada::{Entrada, Flujo, Chip};
use mmu::Mmu;
use receptor::{Enlace, Phy, ReceptorCsi};

const AVISO_IRQ: u32 = 1;
const SIN_CUADROS_NS: i64 = 4_000_000_000;
/// Hasta el último registro de la MMU de entrada.
const BAR_MINIMO: usize = 0x2e_1000;

struct Variante {
    nombre: &'static str,
    firmware: &'static str,
    /// Bytes de cada componente en los metadatos del firmware.
    componente: usize,
    phy: Phy,
    errores_csi: u32,
    acceso_firmware: usize,
    /// En estos el MSI no sirve.
    solo_linea: bool,
    chip: Chip,
}

const fn chip(puertos: u8, irq_csi: usize) -> Chip {
    Chip { puertos, flujos: 12, cola_dispositivo: 16, tipo_sensor: 14, irq_csi }
}

static VARIANTES: [Variante; 5] = [
    Variante {
        nombre: "IPU6 (Tiger Lake)",
        firmware: "intel/ipu/ipu6_fw.bin",
        componente: 84,
        phy: Phy::Doble,
        errores_csi: 0xf_ffff,
        acceso_firmware: 0x1_7000,
        solo_linea: false,
        chip: chip(8, 0x23_8200),
    },
    Variante {
        nombre: "IPU6SE (Jasper Lake)",
        firmware: "intel/ipu/ipu6se_fw.bin",
        componente: 68,
        phy: Phy::Jasper,
        errores_csi: 0x7_ffff,
        acceso_firmware: 0x1_7000,
        solo_linea: false,
        chip: Chip { puertos: 4, flujos: 4, cola_dispositivo: 8, tipo_sensor: 6, irq_csi: 0x23_8200 },
    },
    Variante {
        nombre: "IPU6EP (Alder y Raptor Lake)",
        firmware: "intel/ipu/ipu6ep_fw.bin",
        componente: 84,
        phy: Phy::Doble,
        errores_csi: 0xf_ffff,
        acceso_firmware: 0x1_7000,
        solo_linea: true,
        chip: chip(4, 0x23_8200),
    },
    Variante {
        nombre: "IPU6EP (Alder Lake N)",
        firmware: "intel/ipu/ipu6epadln_fw.bin",
        componente: 84,
        phy: Phy::Doble,
        errores_csi: 0xf_ffff,
        acceso_firmware: 0x1_7000,
        solo_linea: true,
        chip: chip(4, 0x23_8200),
    },
    Variante {
        nombre: "IPU6EP (Meteor Lake)",
        firmware: "intel/ipu/ipu6epmtl_fw.bin",
        componente: 84,
        phy: Phy::Dwc,
        errores_csi: 0xf_ffff,
        acceso_firmware: 0x1_6000,
        solo_linea: true,
        chip: chip(6, 0x23_8700),
    },
];

controlador::modulo! {
    nombre: "ctl-camara-ipu6",
    familia: Camara,
    reglas: &[
        Regla::pci(0x8086, 0x9a19).dato(0),
        Regla::pci(0x8086, 0x4e19).dato(1),
        Regla::pci(0x8086, 0x465d).dato(2),
        Regla::pci(0x8086, 0xa75d).dato(2),
        Regla::pci(0x8086, 0x462e).dato(3),
        Regla::pci(0x8086, 0x7d19).dato(4),
        Regla::pci(0x8086, 0x645d).dato(5),
        Regla::pci(0x8086, 0xb05d).dato(6),
        Regla::pci(0x8086, 0xd719).dato(7),
    ],
    firmware: &[
        "intel/ipu/ipu6_fw.bin",
        "intel/ipu/ipu6se_fw.bin",
        "intel/ipu/ipu6ep_fw.bin",
        "intel/ipu/ipu6epadln_fw.bin",
        "intel/ipu/ipu6epmtl_fw.bin",
        "intel/ipu/ipu7_fw.bin",
        "intel/ipu/ipu7ptl_fw.bin",
        "intel/ipu/ipu8_fw.bin",
    ],
    iniciar: iniciar,
}

struct Marco {
    _fijada: Fijada,
    direccion: u32,
    /// En manos del firmware.
    en_cola: bool,
    _bufer: Arc<Bufer>,
}

/// Cada flujo mapea sus búferes en su propia ventana de la MMU, para
/// soltarlos aunque los demás sigan capturando.
const VENTANA: u32 = 0x4000_0000;
const LARGO_VENTANA: u32 = 0x1000_0000;

/// Dónde empiezan y acaban los mapeos del flujo `n`.
fn ventana(n: usize) -> (u32, u32) {
    let inicio = VENTANA.saturating_add((n as u32).saturating_mul(LARGO_VENTANA));
    (inicio, inicio.saturating_add(LARGO_VENTANA))
}

struct Captura {
    enlace: Enlace,
    marcos: Vec<Marco>,
    /// Hasta dónde llegan sus mapeos en la ventana del flujo.
    fin_mmu: u32,
    bytes: usize,
    comienzo_ns: i64,
    secuencia: u32,
    errores_csi: u32,
    errores_vistos: u32,
    plazo: i64,
}

struct Ipu6 {
    v: &'static Variante,
    aparato: biblioteca::Aparato,
    vectores: Vectores,
    regs: Registros,
    dma: Dma,
    proceso: Mmu,
    mmu: Mmu,
    /// El firmware y su directorio, mapeados para el proceso: el CSE los vuelve
    /// a leer tras una suspensión.
    _firmware: Tramos,
    _directorio: Tramos,
    directorio_en: u32,
    guardian: u32,
    entrada: Entrada,
    receptor: ReceptorCsi,
    /// Un lugar por flujo del firmware.
    capturas: [Option<Captura>; entrada::SIMULTANEAS],
    /// Flujos que no se cerraron: no se reusan hasta apagar la entrada.
    inservibles: u8,
    diario: Diario,
    cuadros: u64,
    ultimo_error: u32,
}

fn compartir(dma: &Dma, mmu: &mut Mmu, datos: &[u8]) -> Result<(Tramos, u32), Fallo> {
    let t = dma.tramos(datos.len())?;
    t.copiar_a(0, datos);
    t.vaciar_cache(0, datos.len());
    let direccion = mmu.mapear(dma, t.tramos())?;
    Ok((t, direccion))
}

/// Con el canal ya en hora, enciende el proceso, autentica y lo apaga.
fn autenticar(regs: &Registros, proceso: &Mmu, directorio: u32, guardian: u32) -> Result<(), Fallo> {
    contrafuerte::interrupciones(regs, guardian);
    contrafuerte::reiniciar_canal(regs, &contrafuerte::SEIS)?;
    contrafuerte::energia(regs, Subsistema::Proceso, true)?;
    proceso.encender(regs);
    let r = if contrafuerte::autenticado(regs, &contrafuerte::SEIS) { Ok(()) } else { contrafuerte::autenticar(regs, directorio) };
    proceso.invalidar(regs);
    let apagado = contrafuerte::energia(regs, Subsistema::Proceso, false);
    contrafuerte::avisar_entrada(regs, false);
    r.and(apagado)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorCamara>, Fallo> {
    if contexto.dato >= siete::PRIMER_DATO {
        return siete::iniciar(contexto);
    }
    let Contexto { aparato, avisos, firmware, mut diario, dato, .. } = contexto;
    let v = VARIANTES.get(dato as usize).ok_or_else(|| Fallo::no_soportado("variante de IPU6 desconocida"))?;
    let aparato = aparato.pci()?;
    Capacidades::de(&aparato).despertar()?;
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    let regs = Registros::bar(&aparato, 0, BAR_MINIMO)?;
    if contrafuerte::ausente(&regs) {
        return Err(Fallo::ausente(v.nombre));
    }
    if !contrafuerte::seguro(&regs, &contrafuerte::SEIS) {
        return Err(Fallo::no_soportado("un IPU6 sin arranque verificado (chip de ingeniería)"));
    }
    let guardian = contrafuerte::guardian(&regs);
    let dma = Dma::nuevo(&aparato, 39)?;
    let mut proceso = Mmu::nueva(&dma, &mmu::PROCESO)?;
    let mut mmu = Mmu::nueva(&dma, &mmu::ENTRADA)?;

    let archivo = firmware.leer(v.firmware)?;
    let (imagen, imagen_en) = compartir(&dma, &mut proceso, &archivo)?;
    let directorio = cpd::directorio(&archivo, imagen_en, v.componente)?;
    let (directorio, directorio_en) = compartir(&dma, &mut proceso, &directorio)?;
    autenticar(&regs, &proceso, directorio_en, guardian)?;
    contrafuerte::arbitraje(&regs);

    let entrada = Entrada::nueva(&dma, &mut mmu, v.chip)?;
    let modos: &[ModoInterrupcion] =
        if v.solo_linea { &[ModoInterrupcion::Linea] } else { &[ModoInterrupcion::Msi, ModoInterrupcion::Linea] };
    let vectores = Vectores::pedir_de(&aparato, &avisos, AVISO_IRQ, 1, 1, modos)?;
    let receptor = ReceptorCsi::nuevo(v.phy, v.errores_csi, v.acceso_firmware);
    diario.anotar(format!("{}: firmware {} autenticado, interrupción {}", v.nombre, v.firmware, vectores.nombre()));
    Ok(Box::new(Ipu6 {
        v,
        aparato,
        vectores,
        regs,
        dma,
        proceso,
        mmu,
        _firmware: imagen,
        _directorio: directorio,
        directorio_en,
        guardian,
        entrada,
        receptor,
        capturas: Default::default(),
        inservibles: 0,
        diario,
        cuadros: 0,
        ultimo_error: 0,
    }))
}

/// Bytes por línea: 10 bits por píxel, en múltiplos de 64.
fn paso(ancho: u32) -> u32 {
    ancho.saturating_mul(10).div_ceil(8).next_multiple_of(64)
}

/// Fija cada búfer en la memoria del sistema y lo mapea en la del IPU, en la
/// ventana del flujo `n`. Da también dónde acaban.
fn fijar(dma: &Dma, mmu: &mut Mmu, n: usize, buferes: Vec<Arc<Bufer>>, largo: usize) -> Result<(Vec<Marco>, u32), Fallo> {
    let (mut fin, limite) = ventana(n);
    let mut marcos = Vec::with_capacity(buferes.len());
    for b in buferes {
        if b.largo() < largo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un búfer de {} bytes para cuadros de {}", b.largo(), largo)));
        }
        let fijada = dma.fijar(b.memoria(), 0, largo, mapeo::ESCRIBIR)?;
        let direccion = match mmu.mapear_en(dma, &mut fin, limite, fijada.tramos()) {
            Ok(d) => d,
            Err(f) => {
                mmu.quitar(dma, ventana(n).0, fin);
                return Err(f);
            }
        };
        marcos.push(Marco { _fijada: fijada, direccion, en_cola: true, _bufer: b });
    }
    Ok((marcos, fin))
}

/// Lo que entrega un puerto para un modo de sensor: RAW10 como llega del enlace.
fn abierto(puerto: u8, puertos: u8, modo: &ModoSensor) -> Result<Abierto, Fallo> {
    if puerto >= puertos {
        return Err(Fallo::nuevo(Causa::Argumento, format!("no hay un puerto CSI-2 {puerto}")));
    }
    if modo.bits != 10 || !matches!(modo.carriles, 1 | 2 | 4) {
        return Err(Fallo::no_soportado(&format!("{} bits por {} carriles", modo.bits, modo.carriles)));
    }
    if modo.ancho == 0 || modo.alto == 0 || modo.ancho > 8192 || modo.alto > 8192 {
        return Err(Fallo::no_soportado(&format!("un cuadro de {}x{}", modo.ancho, modo.alto)));
    }
    let linea = paso(modo.ancho);
    // El DMA puede escribir de más tras la imagen: una línea o 1 KiB.
    let largo = (linea as usize).saturating_mul(modo.alto as usize).saturating_add(linea.max(1024) as usize);
    Ok(Abierto {
        formato: Formato::Bayer { orden: modo.orden, bits: 10, empaquetado: Empaquetado::Mipi },
        ancho: modo.ancho,
        alto: modo.alto,
        intervalo: modo.intervalo,
        linea,
        largo,
    })
}

impl Ipu6 {
    fn capturando(&self) -> bool {
        self.capturas.iter().any(Option::is_some)
    }

    /// El flujo que captura del puerto.
    fn flujo_de(&self, puerto: u8) -> Option<usize> {
        self.capturas.iter().position(|c| c.as_ref().is_some_and(|c| c.enlace.puerto == puerto))
    }

    /// Da energía a la entrada y arranca su firmware: antes del primer flujo.
    fn encender_entrada(&mut self) -> Result<(), Fallo> {
        self.receptor.olvidar();
        self.inservibles = 0;
        contrafuerte::energia(&self.regs, Subsistema::Entrada, true)?;
        self.mmu.encender(&self.regs);
        contrafuerte::arbitraje(&self.regs);
        contrafuerte::sincronizar_reloj(&self.regs, &contrafuerte::SEIS)?;
        contrafuerte::latencia(&self.regs, true);
        self.entrada.abrir(&self.regs)
    }

    /// Empieza a capturar en el flujo `n`, ya abierto.
    fn encender_flujo(&mut self, n: usize, enlace: Enlace, marcos: &[Marco]) -> Result<(), Fallo> {
        for (i, m) in marcos.iter().enumerate() {
            self.entrada.preparar_juego(n, i, m.direccion);
        }
        self.entrada.empezar(&self.regs, n, 0)?;
        for i in 1..marcos.len() {
            self.entrada.capturar(&self.regs, n, i)?;
        }
        self.receptor.encender(&self.regs, enlace, self.v.chip.puertos)?;
        contrafuerte::avisar_entrada(&self.regs, true);
        Ok(())
    }

    /// Apaga la entrada. `true` si quedó sin energía: ya no escribe en memoria.
    fn apagar(&mut self) -> bool {
        contrafuerte::latencia(&self.regs, false);
        contrafuerte::avisar_entrada(&self.regs, false);
        match contrafuerte::energia(&self.regs, Subsistema::Entrada, false) {
            Ok(()) => true,
            Err(f) => {
                self.diario.avisar(f.texto);
                false
            }
        }
    }

    /// Suelta los búferes de un flujo ya retirado de `capturas`. `cerrado` si
    /// el firmware lo dio por cerrado.
    fn soltar(&mut self, n: usize, c: Captura, cerrado: bool) {
        let (inicio, _) = ventana(n);
        if self.capturando() {
            // Otra cámara sigue: solo este flujo pierde sus direcciones.
            self.mmu.quitar(&self.dma, inicio, c.fin_mmu);
            self.mmu.invalidar(&self.regs);
            if !cerrado {
                self.inservibles |= 1 << n;
                core::mem::forget(c.marcos);
            }
        } else if self.apagar() {
            self.mmu.quitar(&self.dma, inicio, c.fin_mmu);
        } else {
            // Puede seguir escribiendo: los búferes no se sueltan.
            core::mem::forget(c.marcos);
        }
    }

    fn parar(&mut self, n: usize) {
        let Some(c) = self.capturas.get_mut(n).and_then(Option::take) else { return };
        // El orden del firmware: vaciar, callar el receptor, cerrar y parar.
        let anotar = |r: Result<(), Fallo>, diario: &mut Diario| match r {
            Ok(()) => true,
            Err(f) => {
                diario.avisar(f.texto);
                false
            }
        };
        anotar(self.entrada.vaciar(&self.regs, n), &mut self.diario);
        anotar(self.receptor.apagar(&self.regs, c.enlace), &mut self.diario);
        let cerrado = anotar(self.entrada.cerrar_flujo(&self.regs, n), &mut self.diario);
        if !self.capturando() {
            anotar(self.entrada.cerrar(&self.regs), &mut self.diario);
        }
        self.soltar(n, c, cerrado);
    }

    /// Lo que el firmware dice de los flujos.
    fn entregar(&mut self, respuestas: Vec<entrada::Respuesta>, sucesos: &mut Vec<Suceso>) {
        let ahora = monotonico();
        for r in respuestas {
            if r.error != 0 && r.error != entrada::DESBORDE {
                self.diario.avisar(format!("el firmware del IPU6 avisa el error {} ({})", r.error, r.detalle));
            }
            let Some(c) = self.capturas.get_mut(usize::from(r.flujo)).and_then(Option::as_mut) else { continue };
            match r.tipo {
                entrada::R_COMIENZO => c.comienzo_ns = ahora,
                entrada::R_DATOS => {
                    let indice = r.juego.wrapping_sub(1);
                    let Some(m) = usize::try_from(indice).ok().and_then(|i| c.marcos.get_mut(i)) else { continue };
                    if !m.en_cola || m.direccion != r.direccion {
                        continue;
                    }
                    m.en_cola = false;
                    sucesos.push(Suceso::Cuadro {
                        camara: c.enlace.puerto,
                        indice: indice as u32,
                        largo: c.bytes,
                        marca_ns: c.comienzo_ns,
                        secuencia: c.secuencia,
                        defectuoso: r.error == entrada::DESBORDE || c.errores_csi != c.errores_vistos,
                    });
                    c.errores_vistos = c.errores_csi;
                    c.secuencia = c.secuencia.wrapping_add(1);
                    c.plazo = ahora.saturating_add(SIN_CUADROS_NS);
                    self.cuadros = self.cuadros.saturating_add(1);
                }
                _ => {}
            }
        }
    }
}

impl Comun for Ipu6 {
    fn describir(&self) -> String {
        let mut estado = String::new();
        for c in self.capturas.iter().flatten() {
            let uno = format!("capturando del puerto CSI-2 {} ({} errores de enlace)", c.enlace.puerto, c.errores_csi);
            if !estado.is_empty() {
                estado.push_str(" y ");
            }
            estado.push_str(&uno);
        }
        if estado.is_empty() {
            estado.push_str("en reposo");
        }
        format!("{}, {}; {} cuadros; último error de enlace {:#x}", self.v.nombre, estado, self.cuadros, self.ultimo_error)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().iter().map(ToString::to_string).collect()
    }

    fn ausente(&self) -> bool {
        contrafuerte::ausente(&self.regs)
    }

    fn suspender(&mut self) -> Vec<String> {
        let capturaba = self.capturando();
        for n in 0..self.capturas.len() {
            self.parar(n);
        }
        if capturaba { alloc::vec![String::from("captura detenida")] } else { Vec::new() }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        if contrafuerte::ausente(&self.regs) {
            return Err(Fallo::ausente(self.v.nombre));
        }
        autenticar(&self.regs, &self.proceso, self.directorio_en, self.guardian)?;
        Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() })
    }
}

impl Receptor for Ipu6 {
    fn puertos(&self) -> u8 {
        self.v.chip.puertos
    }

    fn preparar(&mut self, puerto: u8, modo: &ModoSensor) -> Result<Abierto, Fallo> {
        let salida = abierto(puerto, self.v.chip.puertos, modo)?;
        self.receptor.conocer(puerto, modo.carriles);
        Ok(salida)
    }

    fn iniciar(&mut self, puerto: u8, modo: &ModoSensor, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        if self.flujo_de(puerto).is_some() {
            return Err(Fallo::nuevo(Causa::Lleno, format!("el IPU6 ya captura del puerto {puerto}")));
        }
        let Some(n) = (0..self.entrada.simultaneas())
            .find(|&n| self.inservibles & (1 << n) == 0 && self.capturas.get(n).is_some_and(Option::is_none))
        else {
            return Err(Fallo::nuevo(Causa::Lleno, "el IPU6 no tiene un flujo libre"));
        };
        let abierto = Receptor::preparar(self, puerto, modo)?;
        if buferes.is_empty() || buferes.len() > entrada::MAXIMO_BUFERES {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} búferes", buferes.len())));
        }
        let primero = !self.capturando();
        if primero && !contrafuerte::autenticado(&self.regs, &contrafuerte::SEIS) {
            autenticar(&self.regs, &self.proceso, self.directorio_en, self.guardian)?;
        }
        let (marcos, fin_mmu) = fijar(&self.dma, &mut self.mmu, n, buferes, abierto.largo)?;
        let enlace = Enlace { puerto, carriles: modo.carriles, hz: modo.enlace_hz };
        let flujo = Flujo { puerto, ancho: modo.ancho, alto: modo.alto, paso: abierto.linea };
        let ahora = monotonico();
        let captura = Captura {
            enlace,
            marcos,
            fin_mmu,
            bytes: (abierto.linea as usize).saturating_mul(modo.alto as usize),
            comienzo_ns: ahora,
            secuencia: 0,
            errores_csi: 0,
            errores_vistos: 0,
            plazo: ahora.saturating_add(SIN_CUADROS_NS),
        };
        let encendido = if primero {
            self.encender_entrada()
        } else {
            // La MMU ya traduce: que olvide lo que hubiera de estas direcciones.
            self.mmu.invalidar(&self.regs);
            Ok(())
        };
        if let Err(f) = encendido.and_then(|()| self.entrada.abrir_flujo(&self.regs, n, &flujo)) {
            self.soltar(n, captura, true);
            return Err(f);
        }
        if let Err(f) = self.encender_flujo(n, enlace, &captura.marcos) {
            if let Err(g) = self.receptor.apagar(&self.regs, enlace) {
                self.diario.avisar(g.texto);
            }
            // Con la entrada apagándose entera no hace falta cerrar el flujo.
            let cerrado = primero || self.entrada.cerrar_flujo(&self.regs, n).is_ok();
            self.soltar(n, captura, cerrado);
            return Err(f);
        }
        if let Some(lugar) = self.capturas.get_mut(n) {
            *lugar = Some(captura);
        }
        Ok(())
    }

    fn devolver(&mut self, puerto: u8, indice: u32) {
        let Some(n) = self.flujo_de(puerto) else { return };
        let Some(c) = self.capturas.get_mut(n).and_then(Option::as_mut) else { return };
        let Some(m) = c.marcos.get_mut(indice as usize).filter(|m| !m.en_cola) else { return };
        match self.entrada.capturar(&self.regs, n, indice as usize) {
            Ok(()) => m.en_cola = true,
            Err(f) => self.diario.avisar(f.texto),
        }
    }

    fn detener(&mut self, puerto: u8) {
        if let Some(n) = self.flujo_de(puerto) {
            self.parar(n);
        }
    }
}

impl ControladorCamara for Ipu6 {
    fn como_receptor(&mut self) -> Option<&mut dyn Receptor> {
        Some(self)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        let causas = self.regs.leer32(contrafuerte::ESTADO_IRQ);
        self.regs.escribir32(contrafuerte::BORRAR_IRQ, causas);
        let mut sucesos = Vec::new();
        if self.capturando() && causas & contrafuerte::IRQ_ENTRADA != 0 {
            let (regs, receptor, ultimo) = (&self.regs, &self.receptor, &mut self.ultimo_error);
            let capturas = &mut self.capturas;
            let nuevas = self.entrada.atender(regs, |p| {
                let errores = receptor.causas(regs, p);
                if errores != 0
                    && let Some(c) = capturas.iter_mut().flatten().find(|c| c.enlace.puerto == p)
                {
                    c.errores_csi = c.errores_csi.saturating_add(1);
                    *ultimo = errores;
                }
            });
            let mut respuestas = self.entrada.pendientes();
            respuestas.extend(nuevas);
            self.entregar(respuestas, &mut sucesos);
        }
        if let Err(f) = self.vectores.confirmar(0) {
            self.diario.avisar(format!("la interrupción del IPU6: {f}"));
        }
        sucesos
    }

    fn proximo_plazo(&self) -> Option<i64> {
        if self.entrada.hay_pendientes() {
            return Some(monotonico());
        }
        self.capturas.iter().flatten().map(|c| c.plazo).min()
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        let guardadas = self.entrada.pendientes();
        self.entregar(guardadas, &mut sucesos);
        let ahora = monotonico();
        for c in self.capturas.iter_mut().flatten().filter(|c| c.plazo <= ahora) {
            c.plazo = i64::MAX;
            let puerto = c.enlace.puerto;
            let texto = format!(
                "el puerto CSI-2 {} no entrega cuadros ({} errores de enlace, último {:#x})",
                puerto, c.errores_csi, self.ultimo_error
            );
            self.diario.avisar(texto.clone());
            sucesos.push(Suceso::Fallo { camara: puerto, texto });
        }
        sucesos
    }
}
