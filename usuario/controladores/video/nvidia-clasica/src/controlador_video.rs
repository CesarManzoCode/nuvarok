//! La gráfica como la ve el servicio `video`: sus búferes, sus pantallas por
//! número de conector y la energía.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Aparato, DominioDma, Fijacion, Memoria};
use biblioteca::interfaz::{CLON_REBANADA, FIJAR_CONTIGUO, InfoPantalla, Paquete, mapeo};
use controlador::familias::Comun;
use controlador::familias::video::{
    AudioMonitor, BuferCreado, CambioPantalla, Capacidades, Comprobacion, ControladorVideo, Cuando, Donde, Encendida,
    EstadoConector, EstadoMemoria, Formato, Medidas, Motor, Operacion2d, Parte, PedidoBufer, Perfil, Que2d,
    PedidoCodec, Reanudacion, Suceso, Zona2d, operaciones,
};
use controlador::modulo::Diario;
use controlador::pci::mmio::Registros;
use controlador::{Causa, Contexto, Fallo, Firmware};
use pantalla::edid::Edid;

use crate::bios::Bios;
use crate::bios::dcb::Dcb;
use crate::canal::Generacion;
use crate::chip::{Chip, Familia};
use crate::copias::{Copias, Extremo, Rectangulo};
use crate::energia::{self, Curva, Guardia, Ventilador};
use crate::mem::{self, Vram};
use crate::vpr;
use crate::modo::{Canales, PUNTERO_MAXIMO};
use crate::motor::Recursos;
use crate::relojes::Perfiles;
use crate::soporte::Soporte;
use crate::vista::{Bufer, Vista};

/// Lado máximo de una superficie.
const LADO_MAXIMO: u32 = 16384;
/// Ceros con que se limpia la memoria de video.
const LIMPIEZA: usize = 64 << 10;

/// Los formatos que muestra la pantalla.
const FORMATOS: [Formato; 11] = [
    Formato::Xrgb8888,
    Formato::Argb8888,
    Formato::Xbgr8888,
    Formato::Abgr8888,
    Formato::Rgb565,
    Formato::Xrgb2101010,
    Formato::Argb2101010,
    Formato::Xbgr2101010,
    Formato::Abgr2101010,
    // Los dos, solo en el plano superpuesto.
    Formato::Yuyv,
    Formato::Uyvy,
];

/// Lo que cada búfer tiene reservado.
struct Reservado {
    bufer: Bufer,
    bytes: u64,
    /// En la memoria del sistema (entonces `bufer.direccion` es 0).
    sistema: bool,
    /// Su dirección de bus, si quedó fijada: el motor de copia la alcanza.
    bus: Option<u64>,
    /// La fijación y la memoria del sistema que se entregó.
    _fijacion: Option<Fijacion>,
    _memoria: Option<Memoria>,
}

/// Lo que no cambia al reiniciar el chip.
struct Base<'a> {
    pci: &'a Aparato,
    regs: &'a Registros,
    chip: &'a Chip,
    bios: &'a Bios,
    dcb: &'a Dcb,
    firmware: &'a Firmware,
}

/// Lo que se arma sobre el chip encendido, y se pierde al reiniciarlo.
struct Armada {
    vram: Vram,
    copias: Option<Copias>,
    vista: Vista,
}

/// Deja la placa en marcha y arma memoria, copia y pantalla.
fn levantar(b: &Base<'_>, diario: &mut Diario, avisos: &mut Vec<String>) -> Result<Armada, Fallo> {
    let Base { pci, regs, chip, bios, dcb, firmware } = *b;
    {
        let mut s = Soporte { regs, chip, bios, dcb, avisos: &mut *avisos };
        if energia::arrancar(&mut s)? {
            diario.anotar("la placa no estaba en marcha: se corrieron los guiones del VBIOS");
        }
    }
    // Antes de usar la VRAM. Sin abrirla, lo que caiga en la parte cerrada
    // falla: se dice y se sigue.
    match vpr::abrir(regs, chip, firmware) {
        Ok(true) => diario.anotar("la memoria protegida (VPR) se abrió"),
        Ok(false) => {}
        Err(f) => diario.avisar(format!("parte de la VRAM sigue cerrada: {}", f.texto)),
    }
    let (bar1, largo) = pci.bar(1).map_err(|e| Fallo::sistema("AparatoBar(1)", e))?;
    let bar1 = bar1.ok_or_else(|| Fallo::protocolo("el BAR1 no es de memoria"))?;
    let mut vram = Vram::nueva(regs, chip, bar1, largo)?;
    diario.anotar(format!("VRAM: {} MiB, BAR1 de {} MiB", vram.total >> 20, largo >> 20));
    let generacion = Generacion::de(chip);
    let recursos = Recursos::leer(regs, generacion);
    let copias = match Copias::nuevas(regs, chip, &mut vram) {
        Ok(c) => Some(c),
        Err(f) => {
            diario.avisar(format!("sin motor de copia: {}", f.texto));
            None
        }
    };
    let canales = Canales::nuevo(regs, &mut vram, generacion, recursos)?;
    let total = vram.total;
    let vista = {
        let mut s = Soporte { regs, chip, bios, dcb, avisos };
        Vista::nueva(&mut s, canales, total)
    };
    Ok(Armada { vram, copias, vista })
}

struct Nvidia {
    /// El bus maestro es suyo.
    aparato: Aparato,
    firmware: Firmware,
    /// El chip se reinició y no se pudo volver a armar.
    caido: bool,
    /// Para fijar memoria del sistema.
    dominio: Option<DominioDma>,
    /// `None` si el chip no dio un motor de copia.
    copias: Option<Copias>,
    ventilador: Option<Ventilador>,
    guardia: Guardia,
    /// La curva del ventilador, si el VBIOS la describe.
    curva: Option<Curva>,
    /// Las tablas de relojes y tensión, leídas al primer cambio de perfil.
    perfiles: Option<Perfiles>,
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

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos: _avisos, firmware, mut diario, .. } = contexto;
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
    let base = Base { pci: &pci, regs: &regs, chip: &chip, bios: &bios, dcb: &dcb, firmware: &firmware };
    let Armada { vram, copias, vista } = levantar(&base, &mut diario, &mut avisos)?;
    let dominio = match pci.dominio_dma() {
        Ok(d) => Some(d),
        Err(e) => {
            diario.avisar(format!("sin dominio DMA: las superficies del sistema no se copian ({})", e.nombre()));
            None
        }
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
    let ventilador = Ventilador::de(&regs, &dcb);
    let curva = Curva::de(&bios);
    Ok(Box::new(Nvidia {
        aparato: pci,
        firmware,
        caido: false,
        dominio,
        copias,
        ventilador,
        guardia: Guardia::default(),
        curva,
        perfiles: None,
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
        if self.caido {
            return Err(Fallo::protocolo("la gráfica se reinició y no volvió a armarse: reiníciela otra vez"));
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

    /// Memoria del sistema para un búfer: contigua y fijada si se puede.
    fn reservar_sistema(&self, bytes: u64) -> Result<(Option<u64>, Option<Fijacion>, Option<Memoria>, Memoria), Fallo> {
        let crear = |e| Fallo::sistema("MemoriaCrear", e);
        if let Some(d) = &self.dominio
            && let Ok(m) = Memoria::contigua(d, bytes, 0)
        {
            let mut bus = [0u64];
            let permisos = mapeo::LEER | mapeo::ESCRIBIR;
            // Los CE de Kepler llegan a 40 bits de bus.
            if let Ok(f) = d.fijar(&m, 0, bytes, permisos, FIJAR_CONTIGUO, &mut bus)
                && bus[0].checked_add(bytes).is_some_and(|fin| fin < 1 << 40)
            {
                let parte = m.clonar(CLON_REBANADA, 0, bytes).map_err(|e| Fallo::sistema("MemoriaClonar", e))?;
                return Ok((Some(bus[0]), Some(f), Some(m), parte));
            }
        }
        Ok((None, None, None, Memoria::crear(bytes).map_err(crear)?))
    }

    /// El rectángulo `zona` del búfer `id`: su extremo y los bytes por píxel.
    fn extremo(&self, id: u32, zona: &Zona2d) -> Result<(Extremo, u32), Fallo> {
        let argumento = |t: String| Fallo::nuevo(Causa::Argumento, t);
        let r = self.bufers.get(&id).ok_or_else(|| argumento(format!("no hay búfer {id}")))?;
        let formato = r.bufer.formato.ok_or_else(|| argumento(format!("el búfer {id} no es una imagen")))?;
        let bytes = formato.bytes();
        let dentro = zona.ancho > 0
            && zona.alto > 0
            && zona.x.checked_add(zona.ancho).is_some_and(|x| x <= r.bufer.ancho)
            && zona.y.checked_add(zona.alto).is_some_and(|y| y <= r.bufer.alto);
        if !dentro {
            return Err(argumento(format!("el rectángulo {zona:?} se sale del búfer {id}")));
        }
        let base = match (r.sistema, r.bus) {
            (false, _) => r.bufer.direccion,
            (true, Some(b)) => b,
            (true, None) => {
                return Err(Fallo::no_soportado(&format!("el motor no alcanza el búfer {id} (memoria sin fijar)")));
            }
        };
        let direccion = base + u64::from(zona.y) * u64::from(r.bufer.paso) + u64::from(zona.x) * u64::from(bytes);
        Ok((Extremo { direccion, paso: r.bufer.paso, sistema: r.sistema }, bytes))
    }

    /// Las transferencias de una operación, en el orden en que hay que hacerlas.
    fn rectangulos(&self, o: &Operacion2d) -> Result<Vec<Rectangulo>, Fallo> {
        let (color, origen) = match o.que {
            Que2d::Llenar { color } => (color, None),
            Que2d::Copiar => (0, Some(o.origen)),
            Que2d::Mezclar { .. } => return Err(Fallo::no_soportado("mezclar con el motor de copia")),
            Que2d::Escalar { .. } => return Err(Fallo::no_soportado("escalar con el motor de copia")),
            Que2d::Convertir => return Err(Fallo::no_soportado("convertir formatos con el motor de copia")),
        };
        let Some(origen) = origen else {
            let (destino, bytes) = self.extremo(o.destino, &o.hasta)?;
            let (ancho, alto) = (o.hasta.ancho, o.hasta.alto);
            return Ok(alloc::vec![Rectangulo { destino, origen: None, color, bytes, ancho, alto }]);
        };
        let (ancho, alto) = (o.desde.ancho, o.desde.alto);
        let hasta = Zona2d { x: o.hasta.x, y: o.hasta.y, ancho, alto };
        // Con solapamiento dentro del mismo búfer se copia por tiras que no se
        // pisan, empezando por el lado hacia el que se mueve.
        let (dx, dy) = (hasta.x.abs_diff(o.desde.x), hasta.y.abs_diff(o.desde.y));
        let solapa = origen == o.destino && dx < ancho && dy < alto;
        if solapa && dx == 0 && dy == 0 {
            return Ok(Vec::new());
        }
        let vertical = dy > 0;
        let (largo, tira) = match (solapa, vertical) {
            (false, _) => (alto, alto),
            (true, true) => (alto, dy),
            (true, false) => (ancho, dx),
        };
        let desde_el_final = if vertical { hasta.y > o.desde.y } else { hasta.x > o.desde.x };
        let mut lista = Vec::new();
        let mut hecho = 0;
        while hecho < largo {
            let n = tira.min(largo - hecho);
            let corrido = if solapa && desde_el_final { largo - hecho - n } else { hecho };
            let parte = |z: &Zona2d| match (solapa, vertical) {
                (false, _) => *z,
                (true, true) => Zona2d { y: z.y.saturating_add(corrido), alto: n, ..*z },
                (true, false) => Zona2d { x: z.x.saturating_add(corrido), ancho: n, ..*z },
            };
            let (de, a) = (parte(&o.desde), parte(&hasta));
            let (fuente, bytes_fuente) = self.extremo(origen, &de)?;
            let (destino, bytes) = self.extremo(o.destino, &a)?;
            if bytes != bytes_fuente {
                return Err(Fallo::no_soportado("copiar entre formatos de distinto tamaño"));
            }
            lista.push(Rectangulo { destino, origen: Some(fuente), color: 0, bytes, ancho: a.ancho, alto: a.alto });
            hecho += n;
        }
        Ok(lista)
    }

    /// Llena un trozo y lo copia a otro, y comprueba lo que llegó.
    fn probar_copias(&mut self) -> Result<String, Fallo> {
        const LADO: u32 = 64;
        let largo = u64::from(LADO) * 4 * u64::from(LADO) * 2;
        let copias = self.copias.as_mut().ok_or_else(|| Fallo::no_soportado("el motor de copia"))?;
        let direccion = self.vram.reservar(largo, 0x1000)?;
        let extremo = |d| Extremo { direccion: d, paso: LADO * 4, sistema: false };
        let segundo = direccion + largo / 2;
        let base = Rectangulo { destino: extremo(direccion), origen: None, color: 0x1234_5678, bytes: 4, ancho: LADO, alto: LADO };
        let copia = Rectangulo { destino: extremo(segundo), origen: Some(extremo(direccion)), ..base };
        mem::rellenar(&self.regs, segundo, largo / 2, 0);
        let (bar1, _) = self.vram.bar1();
        let resultado = mem::asentar(&self.regs)
            .and_then(|()| copias.transferir(&self.regs, bar1, &base))
            .and_then(|_| copias.transferir(&self.regs, bar1, &copia))
            .and_then(|v| copias.esperar(&self.regs, v, 2_000_000))
            .and_then(|()| {
                for d in [0, largo / 4, largo / 2 - 4] {
                    let v = mem::leer32(&self.regs, segundo + d);
                    if v != base.color {
                        return Err(Fallo::protocolo(format!("en {d:#x} quedó {v:#010x}")));
                    }
                }
                Ok(String::from("relleno y copia correctos"))
            });
        self.vram.liberar(direccion, largo);
        resultado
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
        lineas.extend(self.copias.as_ref().map(|c| c.describir(&self.regs)));
        if let Some(t) = energia::temperatura(&self.regs, &self.chip) {
            lineas.push(format!("temperatura {} °C", t / 1000));
        }
        if let Some(c) = self.ventilador.and_then(|v| v.ciclo(&self.regs)) {
            lineas.push(format!("ventilador al {c} %"));
        }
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
        let mut extra = Vec::new();
        if let Some(c) = self.copias.as_mut() {
            if let Err(f) = c.terminar(&self.regs) {
                extra.push(format!("FALLO al terminar las copias: {}", f.texto));
            }
            c.perder(&self.regs);
        }
        let mut s = soporte!(self);
        let mut notas = self.vista.suspender(&mut s);
        notas.extend(extra);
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
        match energia::arrancar(&mut s) {
            Ok(si) => {
                if si {
                    notas.push(String::from("la placa se puso en marcha de nuevo"));
                }
            }
            Err(f) => notas.push(format!("FALLO al poner en marcha la placa: {}", f.texto)),
        }
        match vpr::abrir(&self.regs, &self.chip, &self.firmware) {
            Ok(true) => notas.push(String::from("la memoria protegida (VPR) se abrió")),
            Ok(false) => {}
            Err(f) => notas.push(format!("FALLO al abrir la memoria protegida: {}", f.texto)),
        }
        // Los relojes volvieron a ser los del arranque.
        self.perfiles = None;
        self.vista.reanudar(&mut s);
        self.guardia.olvidar();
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
            superpuestos: 1,
            cursor: Some((PUNTERO_MAXIMO, PUNTERO_MAXIMO)),
            lado_maximo: LADO_MAXIMO,
            formatos: FORMATOS.to_vec(),
            vsync: false,
            gama: 1024,
            // Metadatos de HDR por HDMI.
            hdr: true,
            bits: 10,
            sonido: true,
            mst: true,
            operaciones: if self.copias.is_some() { operaciones::LLENAR | operaciones::COPIAR } else { 0 },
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
        let (direccion, bus, fijacion, propia, memoria) = if sistema {
            let (bus, fijacion, propia, memoria) = self.reservar_sistema(bytes)?;
            (0, bus, fijacion, propia, memoria)
        } else {
            let (direccion, memoria) = self.reservar_video(bytes)?;
            (direccion, None, None, None, memoria)
        };
        let id = self.siguiente_bufer;
        let siguiente = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        self.siguiente_bufer = siguiente;
        let bufer = Bufer { direccion, ancho, alto, paso, formato };
        self.bufers.insert(id, Reservado { bufer, bytes, sistema, bus, _fijacion: fijacion, _memoria: propia });
        Ok(BuferCreado { id, paso, bytes, direccion, memoria })
    }

    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo> {
        // Nada en vuelo puede quedar usando lo que se suelta.
        if let Some(c) = self.copias.as_mut()
            && !self.dormido
            && let Err(f) = c.terminar(&self.regs)
        {
            self.avisos.push(f.texto);
        }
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

    // --- Operaciones 2D -------------------------------------------------------------------

    fn operar(&mut self, operacion: &Operacion2d) -> Result<u64, Fallo> {
        self.comprobar_presente()?;
        let lista = self.rectangulos(operacion)?;
        let copias = self.copias.as_mut().ok_or_else(|| Fallo::no_soportado("el motor de copia"))?;
        let (bar1, _) = self.vram.bar1();
        // Lo que el procesador escribió por el BAR1 tiene que estar en la VRAM.
        mem::asentar(&self.regs)?;
        let mut valla = copias.ultima();
        for r in &lista {
            valla = copias.transferir(&self.regs, bar1, r)?;
        }
        Ok(valla)
    }

    fn esperar_valla(&mut self, motor: Option<Motor>, valla: u64, plazo_us: u64) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        if motor.is_some() {
            return Err(Fallo::no_soportado("las vallas de motores de programas"));
        }
        if valla == 0 {
            return Ok(());
        }
        let copias = self.copias.as_mut().ok_or_else(|| Fallo::no_soportado("el motor de copia"))?;
        copias.esperar(&self.regs, valla, plazo_us)
    }

    fn terminar(&mut self) -> Result<(), Fallo> {
        match self.copias.as_mut() {
            Some(c) if !self.dormido => c.terminar(&self.regs),
            _ => Ok(()),
        }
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

    // --- Lo que esta gráfica no puede aquí ------------------------------------------------

    fn abrir_cliente(&mut self) -> Result<u32, Fallo> {
        Err(Fallo::no_soportado(
            "los trabajos de los programas: el motor de gráficos necesita cargar y preparar su microcódigo y este \
             módulo no lo hace",
        ))
    }

    fn abrir_codec(&mut self, _cliente: u32, _pedido: &PedidoCodec) -> Result<u32, Fallo> {
        Err(Fallo::no_soportado(
            "el video comprimido: NVDEC y NVENC de estos chips piden un firmware que no se distribuye",
        ))
    }

    // --- Vida de la gráfica ---------------------------------------------------------------

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        // El módulo no habilita interrupciones: sondea.
        Vec::new()
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        if self.dormido || self.caido {
            return Vec::new();
        }
        if self.regs.ausente(0) {
            self.perdido = true;
            return Vec::new();
        }
        let aviso = self.guardia.mirar(&self.regs, &self.chip, self.ventilador, self.curva.as_ref());
        let mut s = soporte!(self);
        let (avisos, cambio) = self.vista.vigilar(&mut s);
        let mut sucesos: Vec<Suceso> = avisos.into_iter().map(Suceso::Aviso).collect();
        if cambio {
            sucesos.push(Suceso::Conectores);
        }
        sucesos.extend(aviso.map(Suceso::Aviso));
        sucesos
    }

    fn medidas(&mut self) -> Medidas {
        if self.comprobar_presente().is_err() {
            return Medidas::default();
        }
        let gpu = |t| (String::from("GPU"), t);
        let ventilador = |r| (String::from("ventilador"), r);
        Medidas {
            temperaturas: energia::temperatura(&self.regs, &self.chip).map(gpu).into_iter().collect(),
            relojes: energia::relojes(&self.regs, &self.chip),
            ventiladores: energia::revoluciones(&self.regs).map(ventilador).into_iter().collect(),
            ..Medidas::default()
        }
    }

    fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        self.comprobar_presente()?;
        if self.perfiles.is_none() {
            self.perfiles = Some(Perfiles::leer(&self.regs, &self.bios, &self.chip, &self.dcb)?);
        }
        let Some(p) = self.perfiles.as_mut() else { return Ok(()) };
        p.fijar(&self.regs, &self.bios, &self.chip, perfil).map_err(|f| f.en("cambiar los relojes"))
    }

    fn reiniciar(&mut self) -> Result<Vec<Suceso>, Fallo> {
        // Reiniciar es también la salida de `caido`.
        if self.perdido || self.regs.ausente(0) {
            return Err(Fallo::ausente("la gráfica ya no está en el bus"));
        }
        if self.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "la gráfica está dormida"));
        }
        if let Some(c) = self.copias.as_mut() {
            c.perder(&self.regs);
        }
        let mut s = soporte!(self);
        let mut notas = self.vista.suspender(&mut s);
        if let Err(e) = self.aparato.reiniciar() {
            // Sin reinicio del chip: se rearman la pantalla y el motor de copia.
            self.vista.reanudar(&mut s);
            notas.push(format!("el chip no se reinició entero ({}): solo pantalla y motor de copia", e.nombre()));
            let mut sucesos: Vec<Suceso> = notas.into_iter().map(Suceso::Aviso).collect();
            sucesos.push(Suceso::Recuperado { perdio_memoria: false });
            return Ok(sucesos);
        }
        // Desde aquí no queda nada de lo que había en la gráfica.
        self.caido = true;
        self.bufers.clear();
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("AparatoBusMaestro", e))?;
        let base = Base {
            pci: &self.aparato,
            regs: &self.regs,
            chip: &self.chip,
            bios: &self.bios,
            dcb: &self.dcb,
            firmware: &self.firmware,
        };
        let armada = levantar(&base, &mut self.diario, &mut self.avisos)
            .map_err(|f| f.en("volver a armar la gráfica reiniciada"))?;
        self.vram = armada.vram;
        self.copias = armada.copias;
        self.vista = armada.vista;
        self.ventilador = Ventilador::de(&self.regs, &self.dcb);
        self.guardia = Guardia::default();
        // Lo guardado del arranque anterior ya no vale.
        self.perfiles = None;
        self.caido = false;
        let mut sucesos: Vec<Suceso> = notas.into_iter().map(Suceso::Aviso).collect();
        sucesos.push(Suceso::Recuperado { perdio_memoria: true });
        sucesos.push(Suceso::Conectores);
        Ok(sucesos)
    }

    fn probar(&mut self, parte: Parte) -> Vec<Comprobacion> {
        let de_que = match parte {
            Parte::Bios => "vbios",
            Parte::Pantalla => "pantalla",
            Parte::Motores => "motores",
            Parte::Aceleracion => "aceleración",
            Parte::Dibujo => "dibujo",
        };
        let mut lista = Vec::new();
        let mut anotar = |nombre: String, resultado: Result<String, Fallo>| {
            lista.push(Comprobacion { parte: String::from(de_que), nombre, resultado });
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
            Parte::Motores | Parte::Aceleracion => {
                let r = self.probar_copias();
                anotar(String::from("motor de copia"), r);
            }
            Parte::Dibujo => {
                anotar(String::from("dibujo"), Err(Fallo::no_soportado("dibujar con esta gráfica")));
            }
        }
        lista
    }
}
