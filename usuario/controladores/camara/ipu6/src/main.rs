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
    ],
    firmware: &[
        "intel/ipu/ipu6_fw.bin",
        "intel/ipu/ipu6se_fw.bin",
        "intel/ipu/ipu6ep_fw.bin",
        "intel/ipu/ipu6epadln_fw.bin",
        "intel/ipu/ipu6epmtl_fw.bin",
        "intel/ipu/ipu7_fw.bin",
        "intel/ipu/ipu7ptl_fw.bin",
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

struct Captura {
    enlace: Enlace,
    marcos: Vec<Marco>,
    marca_mmu: u32,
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
    captura: Option<Captura>,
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
        captura: None,
        diario,
        cuadros: 0,
        ultimo_error: 0,
    }))
}

/// Bytes por línea: 10 bits por píxel, en múltiplos de 64.
fn paso(ancho: u32) -> u32 {
    ancho.saturating_mul(10).div_ceil(8).next_multiple_of(64)
}

/// Fija cada búfer en la memoria del sistema y lo mapea en la del IPU.
fn fijar(dma: &Dma, mmu: &mut Mmu, buferes: Vec<Arc<Bufer>>, largo: usize) -> Result<Vec<Marco>, Fallo> {
    let mut marcos = Vec::with_capacity(buferes.len());
    for b in buferes {
        if b.largo() < largo {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un búfer de {} bytes para cuadros de {}", b.largo(), largo)));
        }
        let fijada = dma.fijar(b.memoria(), 0, largo, mapeo::ESCRIBIR)?;
        let direccion = mmu.mapear(dma, fijada.tramos())?;
        marcos.push(Marco { _fijada: fijada, direccion, en_cola: true, _bufer: b });
    }
    Ok(marcos)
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
    fn encender(&mut self, enlace: Enlace, flujo: &Flujo, marcos: &[Marco]) -> Result<(), Fallo> {
        contrafuerte::energia(&self.regs, Subsistema::Entrada, true)?;
        self.mmu.encender(&self.regs);
        contrafuerte::arbitraje(&self.regs);
        contrafuerte::sincronizar_reloj(&self.regs, &contrafuerte::SEIS)?;
        contrafuerte::latencia(&self.regs, true);
        self.entrada.abrir(&self.regs)?;
        self.entrada.abrir_flujo(&self.regs, flujo)?;
        for (i, m) in marcos.iter().enumerate() {
            self.entrada.preparar_juego(i, m.direccion);
        }
        self.entrada.empezar(&self.regs, 0)?;
        for i in 1..marcos.len() {
            self.entrada.capturar(&self.regs, i)?;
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

    fn soltar(&mut self, c: Captura) {
        if self.apagar() {
            self.mmu.volver(&self.dma, c.marca_mmu);
        } else {
            // Puede seguir escribiendo: los búferes no se sueltan.
            core::mem::forget(c.marcos);
        }
    }

    fn parar(&mut self) {
        let Some(c) = self.captura.take() else { return };
        // El orden del firmware: vaciar, callar el receptor, cerrar y parar.
        let anotar = |r: Result<(), Fallo>, diario: &mut Diario| {
            if let Err(f) = r {
                diario.avisar(f.texto);
            }
        };
        anotar(self.entrada.vaciar(&self.regs), &mut self.diario);
        anotar(self.receptor.apagar(&self.regs, c.enlace), &mut self.diario);
        anotar(self.entrada.cerrar_flujo(&self.regs), &mut self.diario);
        anotar(self.entrada.cerrar(&self.regs), &mut self.diario);
        self.soltar(c);
    }
}

impl Comun for Ipu6 {
    fn describir(&self) -> String {
        let estado = match &self.captura {
            Some(c) => format!("capturando del puerto CSI-2 {} ({} errores de enlace)", c.enlace.puerto, c.errores_csi),
            None => String::from("en reposo"),
        };
        format!("{}, {}; {} cuadros; último error de enlace {:#x}", self.v.nombre, estado, self.cuadros, self.ultimo_error)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().iter().map(ToString::to_string).collect()
    }

    fn ausente(&self) -> bool {
        contrafuerte::ausente(&self.regs)
    }

    fn suspender(&mut self) -> Vec<String> {
        let capturaba = self.captura.is_some();
        self.parar();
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
        abierto(puerto, self.v.chip.puertos, modo)
    }

    fn iniciar(&mut self, puerto: u8, modo: &ModoSensor, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        if let Some(c) = &self.captura {
            return Err(Fallo::nuevo(Causa::Lleno, format!("el IPU6 ya captura del puerto {}", c.enlace.puerto)));
        }
        let abierto = Receptor::preparar(self, puerto, modo)?;
        if buferes.is_empty() || buferes.len() > entrada::MAXIMO_BUFERES {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} búferes", buferes.len())));
        }
        if !contrafuerte::autenticado(&self.regs, &contrafuerte::SEIS) {
            autenticar(&self.regs, &self.proceso, self.directorio_en, self.guardian)?;
        }
        let marca_mmu = self.mmu.marcar();
        let marcos = match fijar(&self.dma, &mut self.mmu, buferes, abierto.largo) {
            Ok(m) => m,
            Err(f) => {
                self.mmu.volver(&self.dma, marca_mmu);
                return Err(f);
            }
        };
        let enlace = Enlace { puerto, carriles: modo.carriles, hz: modo.enlace_hz };
        let flujo = Flujo { puerto, ancho: modo.ancho, alto: modo.alto, paso: abierto.linea };
        let ahora = monotonico();
        let captura = Captura {
            enlace,
            marcos,
            marca_mmu,
            bytes: (abierto.linea as usize).saturating_mul(modo.alto as usize),
            comienzo_ns: ahora,
            secuencia: 0,
            errores_csi: 0,
            errores_vistos: 0,
            plazo: ahora.saturating_add(SIN_CUADROS_NS),
        };
        if let Err(f) = self.encender(enlace, &flujo, &captura.marcos) {
            self.soltar(captura);
            return Err(f);
        }
        self.captura = Some(captura);
        Ok(())
    }

    fn devolver(&mut self, puerto: u8, indice: u32) {
        let Some(c) = self.captura.as_mut().filter(|c| c.enlace.puerto == puerto) else { return };
        let Some(m) = c.marcos.get_mut(indice as usize).filter(|m| !m.en_cola) else { return };
        match self.entrada.capturar(&self.regs, indice as usize) {
            Ok(()) => m.en_cola = true,
            Err(f) => self.diario.avisar(f.texto),
        }
    }

    fn detener(&mut self, puerto: u8) {
        if self.captura.as_ref().is_some_and(|c| c.enlace.puerto == puerto) {
            self.parar();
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
        if let Some(c) = &mut self.captura
            && causas & contrafuerte::IRQ_ENTRADA != 0
        {
            let (regs, receptor, ultimo) = (&self.regs, &self.receptor, &mut self.ultimo_error);
            let puerto = c.enlace.puerto;
            let respuestas = self.entrada.atender(regs, |p| {
                let errores = receptor.causas(regs, p);
                if errores != 0 && p == puerto {
                    c.errores_csi = c.errores_csi.saturating_add(1);
                    *ultimo = errores;
                }
            });
            let ahora = monotonico();
            for r in respuestas {
                if r.error != 0 && r.error != entrada::DESBORDE {
                    self.diario.avisar(format!("el firmware del IPU6 avisa el error {} ({})", r.error, r.detalle));
                }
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
                            camara: puerto,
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
        if let Err(f) = self.vectores.confirmar(0) {
            self.diario.avisar(format!("la interrupción del IPU6: {f}"));
        }
        sucesos
    }

    fn proximo_plazo(&self) -> Option<i64> {
        self.captura.as_ref().map(|c| c.plazo)
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        let ahora = monotonico();
        let Some(c) = self.captura.as_mut().filter(|c| c.plazo <= ahora) else { return Vec::new() };
        c.plazo = i64::MAX;
        let puerto = c.enlace.puerto;
        let texto = format!(
            "el puerto CSI-2 {} no entrega cuadros ({} errores de enlace, último {:#x})",
            puerto, c.errores_csi, self.ultimo_error
        );
        self.diario.avisar(texto.clone());
        alloc::vec![Suceso::Fallo { camara: puerto, texto }]
    }
}
