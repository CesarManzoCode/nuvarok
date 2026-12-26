//! Lo que ve el servicio `video`: toma la gráfica sin cambiar la imagen y junta
//! la pantalla, la memoria y los motores.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::Instante;
use biblioteca::{Aparato, Memoria};
use controlador::familias::video::tipos::*;
use controlador::familias::video::{ControladorVideo, Reanudacion};
use controlador::familias::Comun;
use controlador::pci::{Dma, Registros};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo};
use intel_pantalla::opregion::OpRegion;
use intel_pantalla::vbt;
use pantalla::edid::{self, Edid};
use pantalla::infoframe;

use crate::chip::{self, Chip};
use crate::memoria::{Bufers, FORMATOS, Ggtt, LADO_MAXIMO};
use crate::mmio::Mmio;
use crate::pantalla::{Pantalla, planos};

/// Registros de configuración PCI.
const CONFIG_ID: u32 = 0x00;
const CONFIG_GMCH: u32 = 0x50;

struct Intel {
    chip: Chip,
    regs: Mmio,
    aparato: Aparato,
    bufers: Bufers,
    pantalla: Pantalla,
    opregion: Option<OpRegion>,
    /// El BAR 2: por él ve el procesador lo que hay en la parte baja de la GGTT.
    apertura: Option<(Memoria, u64)>,
    diario: Diario,
    notas: Vec<String>,
    origen_vbt: String,
    /// Conectores con el sonido puesto.
    con_sonido: Vec<u32>,
}

fn abrir(aparato: Aparato, recursos: &[(String, nv::Recurso)], mut diario: Diario) -> Result<Intel, Fallo> {
    let id = aparato.config_leer(CONFIG_ID, 4).map_err(|e| Fallo::sistema("AparatoConfigLeer(identificador)", e))? as u32;
    let id = (id >> 16) as u16;
    let plataforma = chip::plataforma(id)
        .ok_or_else(|| Fallo::no_soportado(&format!("la gráfica Intel {:04x}: no es de generación 4 a 8", id)))?;
    let chip = Chip { id, plataforma };
    diario.anotar(format!("{} ({:04x})", chip.nombre(), id));

    // BAR 0: registros y GGTT. Su tamaño depende de la generación.
    let minimo = match chip.generacion() {
        4 => 512 * 1024,
        5..=7 => 4 * 1024 * 1024,
        _ => 16 * 1024 * 1024,
    };
    let registros = Registros::bar(&aparato, 0, minimo)?;
    let largo = registros.largo();
    let regs = Mmio::nuevo(registros, chip.base_pantalla());
    let gmch = aparato.config_leer(CONFIG_GMCH, 2).map_err(|e| Fallo::sistema("AparatoConfigLeer(GMCH_CTRL)", e))? as u16;
    let ggtt = Ggtt::abrir(&chip, &regs, largo, gmch)?;

    let dma = Dma::nuevo(&aparato, chip.bits_dma())?;
    aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro", e))?;

    let memoria_fisica = recursos.iter().find(|(n, _)| n == "memoria-fisica").map(|(_, r)| r);
    let opregion = match OpRegion::abrir(&aparato, memoria_fisica) {
        Ok(o) => o,
        Err(f) => {
            diario.avisar(format!("FALLO OpRegion: {}", f));
            None
        }
    };
    let (vbt, origen_vbt) = match vbt::obtener(memoria_fisica, opregion.as_ref()) {
        Ok((v, de)) => {
            diario.anotar(format!("VBT {} de {}", v.version, de));
            (Some(v), format!("{} (versión {})", de, v.version))
        }
        Err(f) => {
            diario.avisar(format!("FALLO VBT: {}", f));
            (None, String::from("no hay"))
        }
    };

    let mut notas = Vec::new();
    let pantalla = Pantalla::abrir(chip, &regs, vbt, &mut notas);
    for n in &notas {
        diario.anotar(format!("firmware: {}", n));
    }

    let apertura = match aparato.bar(2) {
        Ok((Some(m), largo)) => Some((m, largo)),
        _ => None,
    };
    let tope = apertura.as_ref().map_or(0, |a| a.1);
    let mut bufers = Bufers::nuevos(ggtt, dma, tope);
    // Lo que el firmware muestra no se pisa.
    for (direccion, largo) in pantalla.superficies_del_firmware() {
        bufers.ggtt.apartar(direccion, largo);
    }
    if let Some(o) = &opregion {
        o.listo();
    }

    Ok(Intel {
        chip,
        regs,
        aparato,
        bufers,
        pantalla,
        opregion,
        apertura,
        diario,
        notas,
        origen_vbt,
        con_sonido: Vec::new(),
    })
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, diario, recursos, .. } = contexto;
    Ok(Box::new(abrir(aparato.pci()?, &recursos, diario)?))
}

impl Intel {
    /// El paquete AVI de cada HDMI que se acaba de encender.
    fn paquetes(&self, cambios: &[CambioPantalla]) {
        for c in cambios {
            let Some(Senal::Encender(e)) = &c.senal else { continue };
            let bytes = match &e.monitor {
                Some(b) => Some(b.clone()),
                None => self.pantalla.edid(&self.regs, c.conector).ok(),
            };
            let edid = bytes.and_then(|b| Edid::leer(&b).ok());
            let paquete = infoframe::avi(&e.modo, edid.as_ref());
            self.pantalla.enviar_avi(&self.regs, c.conector, &paquete);
        }
    }

    fn comprobaciones_bios(&self) -> Vec<Comprobacion> {
        let vbt = if self.origen_vbt == "no hay" {
            Err(Fallo::nuevo(Causa::Ausente, "no se encontró el VBT"))
        } else {
            Ok(self.origen_vbt.clone())
        };
        alloc::vec![comprobacion("BIOS", "VBT", vbt)]
    }

    fn comprobaciones_pantalla(&mut self) -> Vec<Comprobacion> {
        let mut lista = Vec::new();
        for c in self.pantalla.estados(&self.regs) {
            if !c.conectado {
                continue;
            }
            let r = match self.pantalla.edid(&self.regs, c.id) {
                Ok(e) => Ok(format!("EDID de {} bytes", e.len())),
                Err(f) if f.causa == Causa::NoSoportado => Ok(f.texto),
                Err(f) => Err(f),
            };
            lista.push(comprobacion("pantalla", &format!("conector {} ({:?})", c.id, c.tipo), r));
        }
        lista
    }
}

fn comprobacion(parte: &str, nombre: &str, resultado: Result<String, Fallo>) -> Comprobacion {
    Comprobacion { parte: String::from(parte), nombre: String::from(nombre), resultado }
}

impl Drop for Intel {
    /// Vuelve a la imagen del firmware antes de soltar sus búferes.
    fn drop(&mut self) {
        for f in self.pantalla.restaurar(&self.regs) {
            nv::eprintln!("video: al soltar la gráfica: {}", f);
        }
        if let Some(o) = &self.opregion {
            o.no_listo();
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            nv::eprintln!("video: AparatoBusMaestro(false): {:?} ({})", e, e.nombre());
        }
    }
}

impl Comun for Intel {
    fn describir(&self) -> String {
        let mut s = format!(
            "{} ({:04x}), generación {}\nVBT: {}\n",
            self.chip.nombre(),
            self.chip.id,
            self.chip.generacion(),
            self.origen_vbt
        );
        if let Some(o) = &self.opregion {
            s.push_str(&o.describir());
            s.push('\n');
        }
        s.push_str(&format!(
            "GGTT: {} MiB, libres {} MiB; apertura de {} MiB\n",
            self.bufers.ggtt.bytes() >> 20,
            self.bufers.ggtt.libre() >> 20,
            self.apertura.as_ref().map_or(0, |a| a.1 >> 20)
        ));
        s.push_str(&self.pantalla.informe(&self.regs));
        for n in &self.notas {
            s.push_str(&format!("\nfirmware: {}", n));
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    /// Es parte del procesador: no se puede quitar.
    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        for id in core::mem::take(&mut self.con_sonido) {
            self.pantalla.apagar_audio(&self.regs, id);
        }
        if let Some(o) = &self.opregion {
            o.no_listo();
        }
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro", e))?;
        self.bufers.reanudar(&self.chip, &self.regs);
        let notas =
            self.pantalla.reanudar(&self.regs).into_iter().map(|f| format!("FALLO al reanudar la pantalla: {}", f)).collect();
        if let Some(o) = &self.opregion {
            o.listo();
        }
        // La memoria de las gráficas integradas es la del sistema: se conserva.
        Ok(Reanudacion { retomado: false, perdidas: 0, notas })
    }
}

impl ControladorVideo for Intel {
    fn grafica(&self) -> String {
        String::from(self.chip.nombre())
    }

    fn capacidades(&self) -> Capacidades {
        let lado = planos::lado_cursor(&self.chip);
        Capacidades {
            pantallas: self.pantalla.salidas_maximas(),
            superpuestos: 0,
            cursor: Some((lado, lado)),
            lado_maximo: LADO_MAXIMO,
            formatos: FORMATOS.to_vec(),
            vsync: false,
            gama: 256,
            bits: 8,
            sonido: self.chip.plataforma != chip::Plataforma::I965,
            muestra_sistema: true,
            importa: true,
            ..Capacidades::default()
        }
    }

    // --- Monitores ------------------------------------------------------------------------

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        Ok(self.pantalla.estados(&self.regs))
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        self.pantalla.edid(&self.regs, conector)
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        self.pantalla.modos(&self.regs, conector)
    }

    fn encendidas(&self) -> Vec<Encendida> {
        self.pantalla.encendidas()
    }

    fn i2c_monitor(&mut self, conector: u32, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        self.pantalla.i2c(&self.regs, conector, direccion, escribir, leer)
    }

    // --- Memoria --------------------------------------------------------------------------

    fn crear_bufer(&mut self, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo> {
        self.bufers.crear(&self.regs, pedido)
    }

    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo> {
        self.pantalla.olvidar(bufer);
        self.bufers.destruir(&self.regs, bufer)
    }

    fn importar(&mut self, pedido: &PedidoImportar<'_>) -> Result<BuferCreado, Fallo> {
        self.bufers.importar(&self.regs, pedido)
    }

    fn imagen_nucleo(&self, bufer: u32) -> Option<(&Memoria, u64)> {
        let b = self.bufers.dar(bufer).ok()?;
        let (memoria, largo) = self.apertura.as_ref()?;
        (b.direccion.checked_add(b.bytes)? <= *largo).then_some((memoria, b.direccion))
    }

    fn memoria(&self) -> EstadoMemoria {
        let g = &self.bufers.ggtt;
        EstadoMemoria {
            video: g.bytes(),
            visible: self.apertura.as_ref().map_or(0, |a| a.1),
            video_libre: g.libre(),
            sistema: self.bufers.sistema(),
        }
    }

    // --- Pantalla -------------------------------------------------------------------------

    fn comprobar(&mut self, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        self.pantalla.comprobar(&self.regs, &self.bufers, cambios)
    }

    fn aplicar(&mut self, cambios: &[CambioPantalla], cuando: Cuando) -> Result<(), Fallo> {
        if !matches!(cuando, Cuando::Ahora | Cuando::EnVsync) {
            return Err(Fallo::no_soportado("un cambio de pantalla con aviso o inmediato"));
        }
        self.pantalla.aplicar(&self.regs, &self.bufers, cambios)?;
        self.paquetes(cambios);
        // Los registros de los planos se toman en el blanqueo: con `EnVsync`
        // se vuelve cuando ya se ven.
        if cuando == Cuando::EnVsync {
            for c in cambios {
                if self.pantalla.encendido_en(c.conector).is_some() {
                    self.pantalla.esperar_vsync(&self.regs, c.conector)?;
                }
            }
        }
        Ok(())
    }

    fn terminar_cambio(&mut self, conector: u32) -> Result<(), Fallo> {
        self.pantalla.terminar_cambio(&self.regs, conector)
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        self.pantalla.mover_cursor(&self.regs, conector, x, y)
    }

    fn esperar_vsync(&mut self, conector: u32) -> Result<i64, Fallo> {
        self.pantalla.esperar_vsync(&self.regs, conector)?;
        Ok(Instante::ahora().como_ns())
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        for id in core::mem::take(&mut self.con_sonido) {
            self.pantalla.apagar_audio(&self.regs, id);
        }
        self.pantalla.restaurar(&self.regs)
    }

    fn encender_audio(&mut self, conector: u32, monitor: &AudioMonitor) -> Result<(), Fallo> {
        let hdmi = self.pantalla.salida(conector).is_some_and(|s| !s.dp);
        let eld = edid::eld(monitor, hdmi);
        self.pantalla.encender_audio(&self.regs, conector, &eld)?;
        if !self.con_sonido.contains(&conector) {
            self.con_sonido.push(conector);
        }
        Ok(())
    }

    fn apagar_audio(&mut self, conector: u32) {
        self.con_sonido.retain(|&c| c != conector);
        self.pantalla.apagar_audio(&self.regs, conector);
    }

    fn brillo(&mut self, conector: u32) -> Result<u16, Fallo> {
        self.pantalla.brillo(&self.regs, conector)
    }

    fn fijar_brillo(&mut self, conector: u32, brillo: u16) -> Result<(), Fallo> {
        self.pantalla.fijar_brillo(&self.regs, conector, brillo)
    }

    // --- Vida de la gráfica ---------------------------------------------------------------

    /// No se usan interrupciones: la presencia y el blanqueo se sondean.
    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        Vec::new()
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        // El firmware pide cambios de brillo por el OpRegion (teclas del portátil).
        if let Some(pedido) = self.opregion.as_ref().and_then(OpRegion::pedido) {
            let puesto = match (pedido.brillo, self.pantalla.panel_interno()) {
                (Some(v), Some(panel)) => match self.pantalla.fijar_brillo(&self.regs, panel, u16::from(v) * 257) {
                    Ok(()) => true,
                    Err(f) => {
                        sucesos.push(Suceso::Aviso(format!("brillo pedido por el firmware: {}", f)));
                        false
                    }
                },
                _ => false,
            };
            if let Some(o) = &self.opregion {
                o.contestar(&pedido, puesto);
            }
        }
        sucesos
    }

    fn probar(&mut self, parte: Parte) -> Vec<Comprobacion> {
        match parte {
            Parte::Bios => self.comprobaciones_bios(),
            Parte::Pantalla => self.comprobaciones_pantalla(),
            _ => alloc::vec![comprobacion("módulo", "sin prueba propia", Err(Fallo::no_soportado("esta comprobación")))],
        }
    }
}
