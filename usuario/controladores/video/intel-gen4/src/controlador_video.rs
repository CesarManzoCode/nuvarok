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
use controlador::familias::video::cuadro::Cuadro;
use controlador::familias::video::tipos::*;
use controlador::familias::video::{
    Codificado, Codificar, ControladorVideo, CorrienteAudio, Decodificar, PedidoCodec, Reanudacion, SalidaConSonido,
    SonidoGrafica,
};
use controlador::familias::Comun;
use controlador::pci::{Dma, Registros};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo};
use intel_pantalla::opregion::OpRegion;
use intel_pantalla::vbt;
use pantalla::edid::{self, Edid};
use pantalla::infoframe;

use crate::chip::{self, Chip};
use crate::codec::Codecs;
use crate::memoria::{Bufers, FORMATOS, Ggtt, LADO_MAXIMO};
use crate::mmio::Mmio;
use crate::motor::{Motores, PLAZO_US};
use crate::pantalla::{Pantalla, planos};

/// Registros de configuración PCI.
const CONFIG_ID: u32 = 0x00;
const CONFIG_REVISION: u32 = 0x08;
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
    /// Las salidas con el sonido puesto.
    con_sonido: Vec<SalidaConSonido>,
    /// Sin motores la pantalla funciona igual.
    motores: Result<Motores, Fallo>,
    /// Búferes ya destruidos que algún cliente todavía tiene mapeados.
    retenidos: Vec<u32>,
    codecs: Codecs,
}

fn abrir(aparato: Aparato, recursos: &[(String, nv::Recurso)], mut diario: Diario) -> Result<Intel, Fallo> {
    let id = aparato.config_leer(CONFIG_ID, 4).map_err(|e| Fallo::sistema("AparatoConfigLeer(identificador)", e))? as u32;
    let id = (id >> 16) as u16;
    let plataforma = chip::plataforma(id)
        .ok_or_else(|| Fallo::no_soportado(&format!("la gráfica Intel {:04x}: no es de generación 4 a 8", id)))?;
    let chip = Chip { id, plataforma };
    let revision =
        aparato.config_leer(CONFIG_REVISION, 1).map_err(|e| Fallo::sistema("AparatoConfigLeer(revisión)", e))? as u8;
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
            let texto = format!("{} (versión {})", de, v.version);
            (Some(v), texto)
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
    let mut notas_motores = Vec::new();
    let motores = Motores::abrir(chip, &regs, &mut bufers, &mut notas_motores);
    for n in &notas_motores {
        diario.anotar(format!("motores: {}", n));
    }
    if let Err(f) = &motores {
        diario.avisar(format!("FALLO motores (sigue la pantalla sola): {}", f));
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
        motores,
        retenidos: Vec::new(),
        codecs: Codecs::nuevo(chip, revision),
    })
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, diario, recursos, .. } = contexto;
    Ok(Box::new(abrir(aparato.pci()?, &recursos, diario)?))
}

impl Intel {
    /// Los motores, con lo que necesitan para trabajar.
    fn motores(&mut self) -> Result<(&mut Motores, &Mmio, &mut Bufers), Fallo> {
        match &mut self.motores {
            Ok(m) => Ok((m, &self.regs, &mut self.bufers)),
            Err(f) => Err(f.clone()),
        }
    }

    /// El reinicio de G45 necesita la configuración PCI.
    fn reinicio_pendiente(&mut self) -> Result<(), Fallo> {
        match &mut self.motores {
            Ok(m) => m.reiniciar_por_pci(&self.regs, &self.aparato),
            Err(_) => Ok(()),
        }
    }

    /// Suelta los búferes retenidos que ya nadie tiene mapeados.
    fn soltar_retenidos(&mut self) -> Result<(), Fallo> {
        let Ok(m) = &self.motores else { return Ok(()) };
        let (usados, libres): (Vec<u32>, Vec<u32>) = core::mem::take(&mut self.retenidos).into_iter().partition(|&b| m.usa(b));
        self.retenidos = usados;
        for b in libres {
            if let Ok(m) = &mut self.motores {
                m.olvidar_bufer(&self.regs, &self.bufers, b)?;
            }
            self.bufers.destruir(&self.regs, b)?;
        }
        Ok(())
    }

    /// El paquete AVI de cada HDMI que se acaba de encender.
    fn paquetes(&mut self, cambios: &[CambioPantalla]) {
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
        if let Ok(m) = &mut self.motores {
            for n in m.detener(&self.regs) {
                nv::eprintln!("video: {}", n);
            }
        }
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
        match &self.motores {
            Ok(m) => {
                s.push('\n');
                s.push_str(&m.describir());
            }
            Err(f) => s.push_str(&format!("\nmotores: {}", f)),
        }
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
        for s in core::mem::take(&mut self.con_sonido) {
            self.pantalla.apagar_audio(&self.regs, s.conector);
        }
        let notas = match &mut self.motores {
            Ok(m) => m.suspender(&self.regs),
            Err(_) => Vec::new(),
        };
        if let Some(o) = &self.opregion {
            o.no_listo();
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro", e))?;
        self.bufers.reanudar(&self.chip, &self.regs);
        let mut notas: Vec<String> =
            self.pantalla.reanudar(&self.regs).into_iter().map(|f| format!("FALLO al reanudar la pantalla: {}", f)).collect();
        if let Ok(m) = &mut self.motores
            && let Err(f) = m.reanudar(&self.regs, &self.bufers)
        {
            notas.push(format!("FALLO al reanudar los motores: {}", f));
        }
        if let Some(o) = &self.opregion {
            o.listo();
        }
        // La memoria de las gráficas integradas es la del sistema: se conserva.
        Ok(Reanudacion { retomado: false, perdidas: 0, notas })
    }
}

impl SonidoGrafica for Intel {
    fn salidas(&self) -> Vec<SalidaConSonido> {
        self.con_sonido.iter().filter(|s| self.pantalla.encendido_en(s.conector).is_some()).cloned().collect()
    }

    fn pedir_corriente(&mut self) -> Result<CorrienteAudio, Fallo> {
        crate::pantalla::audio::dar_corriente(&self.regs)?;
        Ok(CorrienteAudio { reloj_pantalla_khz: crate::pantalla::audio::reloj_pantalla_khz(&self.chip, &self.regs) })
    }

    /// El pozo lleva también las tuberías: no se apaga.
    fn soltar_corriente(&mut self) {}
}

impl ControladorVideo for Intel {
    fn grafica(&self) -> String {
        String::from(self.chip.nombre())
    }

    fn capacidades(&self) -> Capacidades {
        let lado = planos::lado_cursor(&self.chip);
        let mut c = Capacidades {
            pantallas: self.pantalla.salidas_maximas(),
            superpuestos: self.pantalla.superpuestos(),
            cursor: Some((lado, lado)),
            lado_maximo: LADO_MAXIMO,
            formatos: FORMATOS.to_vec(),
            vsync: false,
            gama: 256,
            matriz: crate::pantalla::color::sirve(&self.chip),
            bits: 8,
            sonido: self.chip.plataforma != chip::Plataforma::I965,
            mst: self.pantalla.hay_mst(),
            muestra_sistema: true,
            importa: true,
            ..Capacidades::default()
        };
        if let Ok(m) = &self.motores {
            c.codecs = self.codecs.capacidades();
            c.operaciones = operaciones::LLENAR
                | operaciones::COPIAR
                | operaciones::CONVERTIR
                | operaciones::MEZCLAR
                | operaciones::ESCALAR;
            if m.admite_clientes() {
                c.dibuja = true;
                c.motores = alloc::vec![Motor::Graficos, Motor::Computo, Motor::Copias];
                c.arquitectura = String::from(match self.chip.plataforma {
                    chip::Plataforma::SandyBridge => "intel-gen6",
                    chip::Plataforma::IvyBridge | chip::Plataforma::Valleyview => "intel-gen7",
                    chip::Plataforma::Haswell => "intel-gen75",
                    _ => "intel-gen8",
                });
            }
        }
        c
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
        if self.motores.as_ref().is_ok_and(|m| m.usa(bufer)) {
            self.retenidos.push(bufer);
            return Ok(());
        }
        if let Ok(m) = &mut self.motores {
            m.olvidar_bufer(&self.regs, &self.bufers, bufer)?;
        }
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
        for s in core::mem::take(&mut self.con_sonido) {
            self.pantalla.apagar_audio(&self.regs, s.conector);
        }
        self.pantalla.restaurar(&self.regs)
    }

    fn encender_audio(&mut self, conector: u32, monitor: &AudioMonitor) -> Result<(), Fallo> {
        let hdmi = self.pantalla.salida(conector).is_some_and(|s| !s.dp);
        let eld = edid::eld(monitor, hdmi);
        self.pantalla.encender_audio(&self.regs, conector, &eld)?;
        self.con_sonido.retain(|s| s.conector != conector);
        self.con_sonido.push(SalidaConSonido { conector, displayport: !hdmi, eld });
        Ok(())
    }

    fn sonido_grafica(&mut self) -> Option<&mut dyn SonidoGrafica> {
        if crate::pantalla::audio::necesita_corriente(&self.chip) { Some(self) } else { None }
    }

    fn apagar_audio(&mut self, conector: u32) {
        self.con_sonido.retain(|s| s.conector != conector);
        self.pantalla.apagar_audio(&self.regs, conector);
    }

    fn brillo(&mut self, conector: u32) -> Result<u16, Fallo> {
        self.pantalla.brillo(&self.regs, conector)
    }

    fn fijar_brillo(&mut self, conector: u32, brillo: u16) -> Result<(), Fallo> {
        self.pantalla.fijar_brillo(&self.regs, conector, brillo)
    }

    // --- Operaciones 2D del servicio ------------------------------------------------------

    fn operar(&mut self, operacion: &Operacion2d) -> Result<u64, Fallo> {
        self.reinicio_pendiente()?;
        let (m, regs, bufers) = self.motores()?;
        m.operar(regs, bufers, operacion)
    }

    fn dibujar(&mut self, cliente: u32, cuadro: &Cuadro) -> Result<u64, Fallo> {
        self.reinicio_pendiente()?;
        let (m, regs, bufers) = self.motores()?;
        m.dibujar(regs, bufers, cliente, cuadro)
    }

    fn esperar_valla(&mut self, _motor: Option<Motor>, valla: u64, plazo_us: u64) -> Result<(), Fallo> {
        let (m, regs, _) = self.motores()?;
        let r = m.esperar(regs, valla, plazo_us);
        self.reinicio_pendiente()?;
        r
    }

    fn terminar(&mut self) -> Result<(), Fallo> {
        match &mut self.motores {
            Ok(m) => m.terminar(&self.regs),
            Err(_) => Ok(()),
        }
    }

    // --- Espacios y trabajos de los programas ---------------------------------------------

    fn abrir_cliente(&mut self) -> Result<u32, Fallo> {
        let (m, regs, bufers) = self.motores()?;
        m.abrir_cliente(regs, bufers)
    }

    fn cerrar_cliente(&mut self, cliente: u32) -> Result<(), Fallo> {
        self.codecs.cerrar_cliente(&self.regs, &mut self.bufers, cliente);
        let (m, regs, bufers) = self.motores()?;
        m.cerrar_cliente(regs, bufers, cliente)?;
        self.soltar_retenidos()
    }

    // --- Video ----------------------------------------------------------------------------

    fn abrir_codec(&mut self, cliente: u32, pedido: &PedidoCodec) -> Result<u32, Fallo> {
        self.motores()?;
        self.codecs.abrir(cliente, pedido)
    }

    fn cerrar_codec(&mut self, codec: u32) -> Result<(), Fallo> {
        self.codecs.cerrar(&self.regs, &mut self.bufers, codec)
    }

    fn decodificar(&mut self, codec: u32, cuadro: &Decodificar<'_>) -> Result<u64, Fallo> {
        let motores = self.motores.as_mut().map_err(|f| f.clone())?;
        self.codecs.decodificar(&self.regs, &mut self.bufers, motores, codec, cuadro)
    }

    fn codificar(&mut self, codec: u32, cuadro: &Codificar) -> Result<u64, Fallo> {
        let motores = self.motores.as_mut().map_err(|f| f.clone())?;
        self.codecs.codificar(&self.regs, &mut self.bufers, motores, codec, cuadro)
    }

    fn tomar_codificado(&mut self, codec: u32, trabajo: u64) -> Result<Codificado, Fallo> {
        self.codecs.tomar_codificado(codec, trabajo)
    }

    /// Estas generaciones no distinguen en sus páginas lo que se puede ejecutar.
    fn mapear(&mut self, cliente: u32, bufer: u32, direccion: u64, escribir: bool, _ejecutar: bool) -> Result<(), Fallo> {
        let (m, regs, bufers) = self.motores()?;
        m.mapear(regs, bufers, cliente, bufer, direccion, escribir)
    }

    fn desmapear(&mut self, cliente: u32, direccion: u64) -> Result<(), Fallo> {
        let (m, regs, bufers) = self.motores()?;
        m.desmapear(regs, bufers, cliente, direccion)?;
        self.soltar_retenidos()
    }

    fn ordenar(&mut self, cliente: u32, motor: Motor, palabras: &[u32]) -> Result<u64, Fallo> {
        self.reinicio_pendiente()?;
        let (m, regs, bufers) = self.motores()?;
        m.ordenar(regs, bufers, cliente, motor, palabras)
    }

    fn estado_trabajo(&mut self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        let (m, ..) = self.motores()?;
        m.estado(trabajo)
    }

    fn esperar_trabajo(&mut self, trabajo: u64) -> Result<(), Fallo> {
        self.esperar_valla(None, trabajo, PLAZO_US)
    }

    // --- Vida de la gráfica ---------------------------------------------------------------

    /// No se usan interrupciones: la presencia y el blanqueo se sondean.
    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        Vec::new()
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        if let Ok(m) = &mut self.motores {
            let colgados = m.vigilar_motores(&self.regs);
            let hubo = !colgados.is_empty();
            sucesos.extend(colgados.into_iter().map(Suceso::Aviso));
            if let Err(f) = m.reiniciar_por_pci(&self.regs, &self.aparato) {
                sucesos.push(Suceso::Aviso(format!("no se pudo reiniciar la gráfica: {}", f)));
            } else if hubo {
                sucesos.push(Suceso::Recuperado { perdio_memoria: false });
            }
        }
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

    fn reiniciar(&mut self) -> Result<Vec<Suceso>, Fallo> {
        let (m, regs, _) = self.motores()?;
        let hechos = m.reiniciar(regs)?;
        self.reinicio_pendiente()?;
        let mut sucesos: Vec<Suceso> = hechos.into_iter().map(Suceso::Aviso).collect();
        sucesos.push(Suceso::Recuperado { perdio_memoria: false });
        Ok(sucesos)
    }

    fn medidas(&mut self) -> Medidas {
        let mut medidas = Medidas::default();
        if let Ok(m) = &mut self.motores {
            if let Some(khz) = m.energia.reloj_khz() {
                medidas.relojes.push((String::from("gráficos (pedido)"), khz));
            }
            medidas.uso = m.uso();
        }
        medidas
    }

    fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        // El autorrefresco del panel repinta lo que se escribe sin avisar con
        // medio segundo de retraso: en rendimiento no se usa.
        self.pantalla.permitir_psr(&self.regs, perfil != Perfil::Rendimiento);
        let (m, regs, _) = self.motores()?;
        m.fijar_perfil(regs, perfil)
    }

    fn probar(&mut self, parte: Parte) -> Vec<Comprobacion> {
        match parte {
            Parte::Bios => self.comprobaciones_bios(),
            Parte::Pantalla => self.comprobaciones_pantalla(),
            Parte::Motores => match self.motores() {
                Ok((m, regs, bufers)) => {
                    m.probar(regs, bufers).into_iter().map(|(n, r)| comprobacion("motores", &n, r)).collect()
                }
                Err(f) => alloc::vec![comprobacion("motores", "arranque", Err(f))],
            },
            Parte::Aceleracion => {
                let r = self.motores().and_then(|(m, regs, bufers)| m.probar_copia(regs, bufers));
                alloc::vec![comprobacion("aceleración", "llenar y copiar", r)]
            }
            Parte::Dibujo => {
                let r = self.motores().and_then(|(m, regs, bufers)| m.probar_dibujo(regs, bufers));
                alloc::vec![comprobacion("dibujo", "dibujar una imagen", r)]
            }
        }
    }
}
