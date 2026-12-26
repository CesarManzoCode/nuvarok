//! La gráfica como la ve el servicio `video`: sus búferes, sus pantallas por
//! número de conector y la energía.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Aparato, Memoria};
use biblioteca::interfaz::{CLON_REBANADA, InfoPantalla, Paquete};
use controlador::familias::Comun;
use controlador::familias::video::{
    AudioMonitor, BuferCreado, CambioPantalla, Capacidades, Comprobacion, ControladorVideo, Cuando, Donde, Encendida,
    EstadoConector, EstadoMemoria, Formato, Parte, PedidoBufer, Reanudacion, Suceso,
};
use controlador::modulo::Diario;
use controlador::pci::mmio::Registros;
use controlador::{Causa, Contexto, Fallo};
use pantalla::edid::Edid;

use crate::bios::Bios;
use crate::bios::dcb::Dcb;
use crate::bios::guiones;
use crate::canal::Generacion;
use crate::chip::{Chip, Familia};
use crate::mem::Vram;
use crate::modo::{Canales, PUNTERO_MAXIMO};
use crate::motor::Recursos;
use crate::soporte::Soporte;
use crate::vista::{Bufer, Vista};

/// Lado máximo de una superficie.
const LADO_MAXIMO: u32 = 16384;
/// Ceros con que se limpia la memoria de video.
const LIMPIEZA: usize = 64 << 10;

/// Los formatos que muestra la pantalla.
const FORMATOS: [Formato; 9] = [
    Formato::Xrgb8888,
    Formato::Argb8888,
    Formato::Xbgr8888,
    Formato::Abgr8888,
    Formato::Rgb565,
    Formato::Xrgb2101010,
    Formato::Argb2101010,
    Formato::Xbgr2101010,
    Formato::Abgr2101010,
];

/// Lo que cada búfer tiene reservado.
struct Reservado {
    bufer: Bufer,
    bytes: u64,
    /// En la memoria del sistema (entonces `bufer.direccion` es 0).
    sistema: bool,
}

struct Nvidia {
    /// Se conserva: el bus maestro es suyo.
    _aparato: Aparato,
    regs: Registros,
    chip: Chip,
    bios: Bios,
    dcb: Dcb,
    vram: Vram,
    vista: Vista,
    diario: Diario,
    /// Lo que se notó al programar el hardware, para mostrarlo.
    avisos: Vec<String>,
    bufers: BTreeMap<u32, Reservado>,
    siguiente_bufer: u32,
    dormido: bool,
    perdido: bool,
}

// SEGURIDAD: lo único que no es `Send` son los punteros a registros y memoria
// mapeados en el proceso entero; el servicio llama desde un hilo a la vez.
unsafe impl Send for Nvidia {}

/// Las piezas que piden los guiones y la pantalla, sin tomar lo demás.
macro_rules! soporte {
    ($n:expr) => {
        Soporte { regs: &$n.regs, chip: &$n.chip, bios: &$n.bios, dcb: &$n.dcb, avisos: &mut $n.avisos }
    };
}

/// Si la placa todavía no corrió los guiones de arranque del VBIOS (una
/// secundaria, o tras despertar).
fn sin_arrancar(s: &mut Soporte<'_>) -> bool {
    use guiones::Soporte as _;
    if s.regs.leer32(0x02_240c) & 2 != 0 {
        return false;
    }
    // Algunos VBIOS no marcan el bit: el VGA también lo dice.
    let mut vga = |indice: u8| {
        s.vga_escribir(0, 0x3d4, indice);
        s.vga_leer(0, 0x3d5)
    };
    vga(0x00) == 0 && vga(0x1a) == 0
}

/// Corre los guiones de arranque si hace falta. Dice si lo hizo.
fn arrancar(s: &mut Soporte<'_>) -> Result<bool, Fallo> {
    if !sin_arrancar(s) {
        return Ok(false);
    }
    if s.chip.familia >= Familia::Maxwell2 {
        return Err(Fallo::no_soportado(
            "poner en marcha esta placa: desde Maxwell 2 sus guiones de arranque los corre el PMU con un programa \
             del VBIOS, y este módulo no lo carga",
        ));
    }
    let (bios, dcb) = (s.bios, s.dcb);
    guiones::arranque(s, bios, dcb).map_err(|f| f.en("guiones de arranque del VBIOS"))?;
    Ok(true)
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos: _avisos, mut diario, .. } = contexto;
    let pci = aparato.pci()?;
    let regs = Registros::bar(&pci, 0, 0x100_0000)?;
    pci.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro", e))?;
    let chip = Chip::leer(&regs)?;
    diario.anotar(format!("chip {} (NV_PMC_BOOT_0 {:#010x})", chip.nombre(), chip.boot0));
    let bios = Bios::leer(&regs, &chip)?;
    diario.anotar(format!("VBIOS {} leído de {}", bios.version(), bios.origen));
    let dcb = Dcb::leer(&bios)?;
    diario.anotar(format!("DCB {:#04x}: {} salidas", dcb.version, dcb.salidas.len()));
    let mut avisos = Vec::new();
    {
        let mut s = Soporte { regs: &regs, chip: &chip, bios: &bios, dcb: &dcb, avisos: &mut avisos };
        if arrancar(&mut s)? {
            diario.anotar("la placa no estaba en marcha: se corrieron los guiones del VBIOS");
        }
    }
    let (bar1, largo) = pci.bar(1).map_err(|e| Fallo::sistema("AparatoBar(1)", e))?;
    let bar1 = bar1.ok_or_else(|| Fallo::protocolo("el BAR1 no es de memoria"))?;
    let mut vram = Vram::nueva(&regs, &chip, bar1, largo)?;
    diario.anotar(format!("VRAM: {} MiB, BAR1 de {} MiB", vram.total >> 20, largo >> 20));
    let generacion = Generacion::de(&chip);
    let recursos = Recursos::leer(&regs, generacion);
    let canales = Canales::nuevo(&regs, &mut vram, generacion, recursos)?;
    let total = vram.total;
    let vista = {
        let mut s = Soporte { regs: &regs, chip: &chip, bios: &bios, dcb: &dcb, avisos: &mut avisos };
        Vista::nueva(&mut s, canales, total)
    };
    for c in &vista.conectores {
        diario.anotar(c.describir());
    }
    for e in vista.encendidas() {
        diario.anotar(format!("encendido por el firmware: conector {}, {}×{}", e.conector, e.modo.ancho, e.modo.alto));
    }
    for a in &avisos {
        diario.avisar(a.clone());
    }
    Ok(Box::new(Nvidia {
        _aparato: pci,
        regs,
        chip,
        bios,
        dcb,
        vram,
        vista,
        diario,
        avisos,
        bufers: BTreeMap::new(),
        siguiente_bufer: 1,
        dormido: false,
        perdido: false,
    }))
}

impl Nvidia {
    fn comprobar_presente(&self) -> Result<(), Fallo> {
        if self.perdido || self.regs.ausente(0) {
            return Err(Fallo::ausente("la gráfica ya no está en el bus"));
        }
        if self.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "la gráfica está dormida"));
        }
        Ok(())
    }

    /// Cómo se ve cada búfer propio para las operaciones de pantalla.
    fn bufer_de(bufers: &BTreeMap<u32, Reservado>, id: u32) -> Result<Bufer, Fallo> {
        let r = bufers.get(&id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay búfer {id}")))?;
        if r.sistema {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("el búfer {id} está en la memoria del sistema: la pantalla solo lee la de video"),
            ));
        }
        Ok(r.bufer)
    }

    /// Pone a cero `largo` bytes de la memoria de un búfer.
    fn limpiar(memoria: &Memoria, largo: u64) -> Result<(), Fallo> {
        let ceros = alloc::vec![0u8; LIMPIEZA];
        let mut hecho = 0u64;
        while hecho < largo {
            let n = (largo - hecho).min(LIMPIEZA as u64);
            memoria.escribir(hecho, &ceros[..n as usize]).map_err(|e| Fallo::sistema("MemoriaEscribir", e))?;
            hecho += n;
        }
        Ok(())
    }

    fn reservar_video(&mut self, bytes: u64) -> Result<(u64, Memoria), Fallo> {
        let direccion = self.vram.reservar(bytes, 0x1000)?;
        let (bar1, _) = self.vram.bar1();
        let hecho = bar1
            .clonar(CLON_REBANADA, direccion, bytes)
            .map_err(|e| Fallo::sistema("MemoriaClonar", e))
            .and_then(|m| Nvidia::limpiar(&m, bytes).map(|()| m));
        match hecho {
            Ok(memoria) => Ok((direccion, memoria)),
            Err(f) => {
                self.vram.liberar(direccion, bytes);
                Err(f)
            }
        }
    }
}

impl Comun for Nvidia {
    fn describir(&self) -> String {
        let mut lineas = Vec::new();
        lineas.push(format!("{} (NV_PMC_BOOT_0 {:#010x})", self.chip.nombre(), self.chip.boot0));
        lineas.push(format!("VBIOS {} de {}", self.bios.version(), self.bios.origen));
        lineas.push(format!("VRAM {} MiB, libres para búferes {} MiB", self.vram.total >> 20, self.vram.libre() >> 20));
        lineas.push(format!("búferes: {}", self.bufers.len()));
        lineas.extend(self.vista.describir_estado(&self.regs));
        lineas.extend(self.avisos.iter().map(|a| format!("aviso: {a}")));
        lineas.join("\n")
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.perdido || self.regs.ausente(0)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut s = soporte!(self);
        let notas = self.vista.suspender(&mut s);
        self.dormido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if self.regs.ausente(0) {
            self.perdido = true;
            return Err(Fallo::ausente("la gráfica no contesta al despertar"));
        }
        let mut notas = Vec::new();
        let mut s = soporte!(self);
        match arrancar(&mut s) {
            Ok(si) => {
                if si {
                    notas.push(String::from("guiones de arranque del VBIOS corridos de nuevo"));
                }
            }
            Err(f) => notas.push(format!("FALLO al poner en marcha la placa: {}", f.texto)),
        }
        self.vista.reanudar(&mut s);
        self.dormido = false;
        // La VRAM se perdió con la energía: los búferes siguen, sin contenido.
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorVideo for Nvidia {
    fn grafica(&self) -> String {
        format!("NVIDIA {}", self.chip.nombre())
    }

    fn capacidades(&self) -> Capacidades {
        let generacion = self.vista.canales.generacion;
        Capacidades {
            pantallas: self.vista.canales.recursos.cabezas().count() as u32,
            superpuestos: 0,
            cursor: Some((PUNTERO_MAXIMO, PUNTERO_MAXIMO)),
            lado_maximo: LADO_MAXIMO,
            formatos: FORMATOS.to_vec(),
            vsync: false,
            gama: 1024,
            bits: 10,
            sonido: true,
            mst: false,
            arquitectura: String::from(if generacion == Generacion::NvDisplay { "gv100" } else { "" }),
            ..Capacidades::default()
        }
    }

    // --- Monitores ------------------------------------------------------------------------

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        Ok(self.vista.estados(&mut s))
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        self.vista.edid(&mut s, conector)
    }

    fn encendidas(&self) -> Vec<Encendida> {
        self.vista.encendidas()
    }

    fn i2c_monitor(&mut self, conector: u32, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        self.vista.i2c_monitor(&mut s, conector, direccion, escribir, leer)
    }

    // --- Memoria --------------------------------------------------------------------------

    fn crear_bufer(&mut self, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo> {
        self.comprobar_presente()?;
        let argumento = |t: String| Fallo::nuevo(Causa::Argumento, t);
        let (ancho, alto, paso, formato, bytes) = match &pedido.forma {
            Some(f) => {
                if !FORMATOS.contains(&f.formato) {
                    return Err(Fallo::no_soportado(&format!("una superficie {:?}", f.formato)));
                }
                if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO {
                    return Err(argumento(format!("superficie de {}×{}: cada lado va de 1 a {LADO_MAXIMO}", f.ancho, f.alto)));
                }
                let paso = (f.ancho * f.formato.bytes()).next_multiple_of(256);
                (f.ancho, f.alto, paso, Some(f.formato), u64::from(paso) * u64::from(f.alto))
            }
            None => {
                if pedido.bytes == 0 || pedido.bytes > 1 << 30 {
                    return Err(argumento(format!("búfer de {} bytes: va de 1 byte a 1 GiB", pedido.bytes)));
                }
                let ancho = pedido.bytes.div_ceil(4) as u32;
                (ancho, 1, 0, None, pedido.bytes)
            }
        };
        let bytes = bytes.next_multiple_of(0x1000);
        let sistema = pedido.donde == Donde::Sistema;
        let (direccion, memoria) = if sistema {
            (0, Memoria::crear(bytes).map_err(|e| Fallo::sistema("MemoriaCrear", e))?)
        } else {
            self.reservar_video(bytes)?
        };
        let id = self.siguiente_bufer;
        let siguiente = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        self.siguiente_bufer = siguiente;
        let bufer = Bufer { direccion, ancho, alto, paso, formato };
        self.bufers.insert(id, Reservado { bufer, bytes, sistema });
        Ok(BuferCreado { id, paso, bytes, direccion, memoria })
    }

    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo> {
        let r = self
            .bufers
            .remove(&bufer)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay búfer {bufer}")))?;
        if !r.sistema {
            self.vram.liberar(r.bufer.direccion, r.bytes);
        }
        Ok(())
    }

    fn imagen_nucleo(&self, bufer: u32) -> Option<(&Memoria, u64)> {
        let r = self.bufers.get(&bufer)?;
        (!r.sistema).then(|| (self.vram.bar1().0, r.bufer.direccion))
    }

    fn memoria(&self) -> EstadoMemoria {
        let visible = self.vram.bar1().1.min(self.vram.total);
        let sistema = self.bufers.values().filter(|r| r.sistema).map(|r| r.bytes).sum();
        EstadoMemoria { video: self.vram.total, visible, video_libre: self.vram.libre(), sistema }
    }

    // --- Pantalla -------------------------------------------------------------------------

    fn tomar_pantalla(&mut self, firmware: &Memoria, info: &InfoPantalla) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        // Sin hallarla, solo falta volver a ella: la pantalla sigue siendo usable.
        if let Err(f) = self.vista.buscar_firmware(&mut s, firmware, info) {
            self.avisos.push(f.texto);
        }
        Ok(())
    }

    fn comprobar(&mut self, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        let bufers = &self.bufers;
        self.vista.comprobar(&mut s, cambios, &|id| Nvidia::bufer_de(bufers, id))
    }

    fn aplicar(&mut self, cambios: &[CambioPantalla], cuando: Cuando) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        let bufers = &self.bufers;
        self.vista.aplicar(&mut s, cambios, cuando, &|id| Nvidia::bufer_de(bufers, id))
    }

    fn terminar_cambio(&mut self, conector: u32) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        self.vista.terminar_cambio(&mut s, conector)
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        self.vista.mover_cursor(&mut s, conector, x, y)
    }

    fn esperar_vsync(&mut self, conector: u32) -> Result<i64, Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        self.vista.vsync(&mut s, conector)?;
        Ok(biblioteca::tiempo::Instante::ahora().como_ns())
    }

    fn comprobar_imagen(&mut self, conector: u32, _bufer: u32) -> Result<Option<String>, Fallo> {
        self.comprobar_presente()?;
        // El hardware no deja leer lo que sale por el cable: se mira que la
        // cabeza esté barriendo.
        let mut s = soporte!(self);
        if let Err(f) = self.vista.vsync(&mut s, conector) {
            let estado = self.vista.describir_estado(&self.regs).join("; ");
            return Err(Fallo::nuevo(f.causa, format!("{}: {estado}", f.texto)));
        }
        Ok(None)
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        if let Err(f) = self.comprobar_presente() {
            return alloc::vec![f];
        }
        let mut s = soporte!(self);
        self.vista.restaurar(&mut s)
    }

    fn asegurar_imagen(&mut self) -> Result<Option<String>, Fallo> {
        self.comprobar_presente()?;
        if self.vista.muestra_firmware() {
            return Ok(None);
        }
        let mut s = soporte!(self);
        match self.vista.restaurar(&mut s).into_iter().next() {
            None => Ok(Some(String::from("se volvió a encender la imagen del firmware"))),
            Some(f) => Err(f),
        }
    }

    fn encender_audio(&mut self, conector: u32, monitor: &AudioMonitor) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        self.vista.encender_audio(&mut s, conector, monitor)
    }

    fn apagar_audio(&mut self, conector: u32) {
        if self.comprobar_presente().is_ok() {
            let mut s = soporte!(self);
            self.vista.apagar_audio(&mut s, conector);
        }
    }

    fn brillo(&mut self, conector: u32) -> Result<u16, Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        self.vista.brillo(&mut s, conector)
    }

    fn fijar_brillo(&mut self, conector: u32, brillo: u16) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        self.vista.fijar_brillo(&mut s, conector, brillo)
    }

    // --- Vida de la gráfica ---------------------------------------------------------------

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        // El módulo no habilita interrupciones: sondea.
        Vec::new()
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        if self.dormido {
            return Vec::new();
        }
        if self.regs.ausente(0) {
            self.perdido = true;
            return Vec::new();
        }
        let mut s = soporte!(self);
        self.vista.vigilar(&mut s).into_iter().map(Suceso::Aviso).collect()
    }

    fn reiniciar(&mut self) -> Result<Vec<Suceso>, Fallo> {
        self.comprobar_presente()?;
        let mut s = soporte!(self);
        let notas = self.vista.suspender(&mut s);
        self.vista.reanudar(&mut s);
        let mut sucesos: Vec<Suceso> = notas.into_iter().map(Suceso::Aviso).collect();
        sucesos.push(Suceso::Recuperado { perdio_memoria: false });
        Ok(sucesos)
    }

    fn probar(&mut self, parte: Parte) -> Vec<Comprobacion> {
        let mut lista = Vec::new();
        let mut anotar = |nombre: String, resultado: Result<String, Fallo>| {
            lista.push(Comprobacion { parte, nombre, resultado });
        };
        if let Err(f) = self.comprobar_presente() {
            anotar(String::from("la gráfica"), Err(f));
            return lista;
        }
        match parte {
            Parte::Bios => {
                anotar(String::from("VBIOS"), Ok(format!("versión {}, {}", self.bios.version(), self.bios.origen)));
                anotar(String::from("DCB"), Ok(format!("{} salidas, {} conectores", self.dcb.salidas.len(), self.vista.conectores.len())));
            }
            Parte::Pantalla => {
                let mut s = soporte!(self);
                for e in self.vista.estados(&mut s) {
                    if !e.conectado {
                        continue;
                    }
                    let r = self.vista.edid(&mut s, e.id).and_then(|b| {
                        let edid = Edid::leer(&b).map_err(|_| Fallo::protocolo("EDID que no se entiende"))?;
                        Ok(format!("{} ({} modos)", edid.nombre(), edid.modos().len()))
                    });
                    anotar(format!("monitor del conector {}", e.id), r);
                }
            }
            Parte::Motores | Parte::Aceleracion | Parte::Dibujo => {
                anotar(String::from("motores"), Err(Fallo::no_soportado("los motores de esta gráfica")));
            }
        }
        lista
    }
}
