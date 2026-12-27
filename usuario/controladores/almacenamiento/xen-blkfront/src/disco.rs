//! La conexión por XenBus, los pedidos y sus errores.
//!
//! Los datos se copian a páginas propias ya concedidas: el servicio los manda
//! como bytes (`dma()` es `None`). Un pedido no se puede abortar: el que se
//! vence cierra la conexión, se abre otra y se repite una vez lo que estaba
//! dentro.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::buses::xen::AparatoXen;
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, Datos, FalloOrden, InfoUnidad, Limites, Lugar,
    Novedades, Orden, Que, Reanudacion, Respuesta, Terminada, TipoUnidad, Transporte, estado as en, sabe,
};
use controlador::modulo::Diario;
use controlador::pci::Dma;
use controlador::{Avisos, Con, Fallo, espera};
use nv::Memoria;
use nv::interfaz::mapeo;
use xen_anillo::Anillo;

const AVISO_PUERTO: u32 = 0;
const AVISO_DORSO: u32 = 1;
const PAGINA: usize = 4096;
/// Una entrada del anillo (ABI x86_64) y las que caben en la página.
const ENTRADA: usize = 112;
const RANURAS: usize = 32;
/// Segmentos en el pedido mismo y, con descriptores indirectos, como mucho.
const DIRECTOS: usize = 11;
const INDIRECTOS: usize = 32;
const SECTOR: u64 = 512;
const PLAZO_US: u64 = 10_000_000;
const PLAZO_MS: u64 = 60_000;
const UNIDAD: u32 = 1;

const OP_LEER: u8 = 0;
const OP_ESCRIBIR: u8 = 1;
const OP_VACIAR: u8 = 3;
const OP_DESCARTAR: u8 = 5;
const OP_INDIRECTO: u8 = 6;

const ESTADO_BIEN: i16 = 0;
const ESTADO_NO_ADMITIDO: i16 = -2;

const INFO_OPTICA: u32 = 1;
const INFO_REMOVIBLE: u32 = 2;
const INFO_SOLO_LECTURA: u32 = 4;

/// Estados de XenBus.
const INICIANDO: u32 = 1;
const ESPERANDO: u32 = 2;
const INICIADO: u32 = 3;
const CONECTADO: u32 = 4;
const CERRANDO: u32 = 5;
const CERRADO: u32 = 6;

fn ahora_ms() -> u64 {
    u64::try_from(monotonico()).unwrap_or(0) / 1_000_000
}

/// Memoria propia que se le concede al dorso.
struct Area {
    memoria: Memoria,
    direccion: usize,
    largo: usize,
}

impl Area {
    fn nueva(largo: usize) -> Result<Area, Fallo> {
        let memoria = Memoria::crear(largo as u64).con("MemoriaCrear de un búfer de disco")?;
        let direccion = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear")?;
        Ok(Area { memoria, direccion, largo })
    }

    fn escribir(&self, en: usize, datos: &[u8]) {
        if en.checked_add(datos.len()).is_none_or(|f| f > self.largo) {
            return;
        }
        // SEGURIDAD: dentro del mapeo propio, y `datos` es otra memoria.
        unsafe { core::ptr::copy_nonoverlapping(datos.as_ptr(), (self.direccion + en) as *mut u8, datos.len()) };
    }

    fn leer(&self, en: usize, datos: &mut [u8]) {
        if en.checked_add(datos.len()).is_none_or(|f| f > self.largo) {
            return;
        }
        // SEGURIDAD: igual; se copia antes de mirarlo.
        unsafe { core::ptr::copy_nonoverlapping((self.direccion + en) as *const u8, datos.as_mut_ptr(), datos.len()) };
    }
}

struct Areas {
    anillo: Area,
    indirectas: Area,
    datos: Area,
}

impl Areas {
    fn nuevas() -> Result<Areas, Fallo> {
        Ok(Areas {
            anillo: Area::nueva(PAGINA)?,
            indirectas: Area::nueva(RANURAS * PAGINA)?,
            datos: Area::nueva(RANURAS * INDIRECTOS * PAGINA)?,
        })
    }
}

struct Marcha {
    anillo: Anillo,
    puerto: u32,
    ref_datos: Vec<u32>,
    ref_indirectas: Vec<u32>,
    concedidas: Vec<u32>,
}

struct Pedido {
    orden: Orden,
    vence: u64,
    repetido: bool,
}

pub struct Disco {
    aparato: Box<dyn AparatoXen>,
    avisos: Avisos,
    areas: Areas,
    /// Quedó memoria que el dorso todavía ve: la próxima vez, otra.
    sucias: bool,
    marcha: Option<Marcha>,
    manija: u16,
    segmentos: usize,
    vaciar: bool,
    descartar: bool,
    info: InfoUnidad,
    pedidos: Vec<Option<Pedido>>,
    esperan: VecDeque<(Orden, bool)>,
    terminadas: Vec<Terminada>,
    cambios: Vec<CambioUnidad>,
    contadores: Contadores,
    registro: VecDeque<String>,
    diario: Diario,
    recuperaciones_seguidas: u32,
    anunciada: bool,
    suspendido: bool,
    ausente: bool,
}

impl Disco {
    pub fn abrir(aparato: Box<dyn AparatoXen>, avisos: Avisos, diario: Diario) -> Result<Disco, Fallo> {
        let manija = aparato.leer("virtual-device")?.and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0);
        let mut pedidos = Vec::new();
        pedidos.resize_with(RANURAS, || None);
        let mut d = Disco {
            aparato,
            avisos,
            areas: Areas::nuevas()?,
            sucias: false,
            marcha: None,
            manija: manija as u16,
            segmentos: DIRECTOS,
            vaciar: false,
            descartar: false,
            info: InfoUnidad { lugar: Lugar { puerto: manija, objetivo: 0, unidad: 0 }, ..InfoUnidad::default() },
            pedidos,
            esperan: VecDeque::new(),
            terminadas: Vec::new(),
            cambios: Vec::new(),
            contadores: Contadores::default(),
            registro: VecDeque::new(),
            diario,
            recuperaciones_seguidas: 0,
            anunciada: false,
            suspendido: false,
            ausente: false,
        };
        if let Err(f) = d.conectar() {
            d.desconectar();
            return Err(f);
        }
        Ok(d)
    }

    fn estado_del_dorso(&self) -> Result<u32, Fallo> {
        Ok(self.aparato.leer_dorso("state")?.and_then(|v| v.trim().parse().ok()).unwrap_or(0))
    }

    fn numero(&self, clave: &str) -> Result<Option<u64>, Fallo> {
        Ok(self.aparato.leer_dorso(clave)?.and_then(|v| v.trim().parse().ok()))
    }

    fn esperar_dorso(&self, que: &str, quiere: &[u32]) -> Result<(), Fallo> {
        espera::exigir(que, PLAZO_US, || self.estado_del_dorso().is_ok_and(|e| quiere.contains(&e)))
    }

    fn poner_estado(&self, estado: u32) -> Result<(), Fallo> {
        self.aparato.escribir(&[("state", format!("{}", estado).as_str())])
    }

    /// El cierre de XenBus, por los dos lados.
    fn cerrar(&self) -> Result<(), Fallo> {
        self.poner_estado(CERRANDO)?;
        self.esperar_dorso("que el dorso de Xen cierre el disco", &[CERRANDO, CERRADO])?;
        self.poner_estado(CERRADO)?;
        self.esperar_dorso("que el dorso de Xen quede cerrado", &[CERRADO, ESPERANDO])
    }

    fn conectar(&mut self) -> Result<(), Fallo> {
        if self.sucias {
            self.areas = Areas::nuevas()?;
            self.sucias = false;
        }
        if matches!(self.estado_del_dorso()?, CONECTADO | CERRANDO) {
            self.cerrar()?;
        }
        if self.estado_del_dorso()? != ESPERANDO {
            self.poner_estado(INICIANDO)?;
            self.esperar_dorso("que el dorso de Xen espere la conexión del disco", &[ESPERANDO])?;
        }
        let indirectos = self.numero("feature-max-indirect-segments")?.unwrap_or(0);
        self.segmentos =
            usize::try_from(indirectos).map_or(INDIRECTOS, |n| n.min(INDIRECTOS)).max(DIRECTOS);

        let mut concedidas = Vec::new();
        let puesto = self.abrir_anillo(&mut concedidas);
        if puesto.is_err()
            && self.marcha.is_none()
            && !concedidas.is_empty()
            && let Err(f) = self.aparato.revocar(&concedidas)
        {
            self.sucias = true;
            self.diario.avisar(format!("{}", f));
        }
        puesto?;
        self.esperar_dorso("que el dorso de Xen conecte el disco", &[CONECTADO])?;
        self.leer_unidad()?;
        self.poner_estado(CONECTADO)?;
        self.aparato.vigilar(&self.avisos, AVISO_DORSO)
    }

    fn conceder(&mut self, cual: u8, todas: &mut Vec<u32>) -> Result<Vec<u32>, Fallo> {
        let area = match cual {
            0 => &self.areas.anillo,
            1 => &self.areas.indirectas,
            _ => &self.areas.datos,
        };
        // Las páginas indirectas el dorso solo las lee.
        let referencias = self.aparato.conceder(&area.memoria, area.largo, cual == 1)?;
        todas.extend_from_slice(&referencias);
        if referencias.len() != area.largo / PAGINA {
            return Err(Fallo::protocolo("los buses de Xen concedieron otra cantidad de páginas"));
        }
        Ok(referencias)
    }

    fn abrir_anillo(&mut self, concedidas: &mut Vec<u32>) -> Result<(), Fallo> {
        // SEGURIDAD: página propia mapeada; 64 + 32 entradas de 112 caben en ella.
        let anillo = unsafe { Anillo::nuevo(self.areas.anillo.direccion, ENTRADA, RANURAS as u32) };
        let a_anillo = self.conceder(0, concedidas)?;
        let ref_indirectas = self.conceder(1, concedidas)?;
        let ref_datos = self.conceder(2, concedidas)?;
        let puerto = self.aparato.abrir_puerto(&self.avisos, AVISO_PUERTO)?;
        let (r_anillo, r_puerto) = (format!("{}", a_anillo[0]), format!("{}", puerto));
        let escrito = self.aparato.escribir(&[
            ("ring-ref", r_anillo.as_str()),
            ("event-channel", r_puerto.as_str()),
            ("protocol", "x86_64-abi"),
            ("state", format!("{}", INICIADO).as_str()),
        ]);
        // Desde aquí el dorso puede estar usando las páginas.
        self.marcha = Some(Marcha { anillo, puerto, ref_datos, ref_indirectas, concedidas: concedidas.clone() });
        escrito?;
        self.aparato.notificar(puerto)
    }

    /// Las claves del disco; anota si cambiaron.
    fn leer_unidad(&mut self) -> Result<(), Fallo> {
        let tamano = self.numero("sector-size")?.unwrap_or(512);
        if !(512..=PAGINA as u64).contains(&tamano) || !tamano.is_power_of_two() {
            return Err(Fallo::protocolo(format!("el disco de Xen dice sectores de {} bytes", tamano)));
        }
        let sectores = self.numero("sectors")?.ok_or_else(|| Fallo::protocolo("el disco de Xen no dice su tamaño"))?;
        let banderas = self.numero("info")?.unwrap_or(0) as u32;
        let fisico = self.numero("physical-sector-size")?.unwrap_or(tamano);
        self.vaciar = self.numero("feature-flush-cache")? == Some(1);
        self.descartar = self.numero("feature-discard")? == Some(1);
        let granularidad = self.numero("discard-granularity")?.unwrap_or(tamano) / tamano;
        let desfase = self.numero("discard-alignment")?.unwrap_or(0) / tamano;

        let optica = banderas & INFO_OPTICA != 0;
        let mut info = InfoUnidad {
            tipo: if optica { TipoUnidad::Optica } else { TipoUnidad::Disco },
            transporte: Transporte::Virtual,
            lugar: self.info.lugar,
            fabricante: String::from("Xen"),
            modelo: String::from(if optica { "Óptica de Xen" } else { "Disco de Xen" }),
            sectores: sectores / (tamano / SECTOR),
            tamano_sector: tamano as u32,
            tamano_fisico: u32::try_from(fisico).unwrap_or(tamano as u32).max(tamano as u32),
            cola: RANURAS as u32,
            ..InfoUnidad::default()
        };
        if banderas & INFO_REMOVIBLE != 0 || optica {
            info.sabe |= sabe::REMOVIBLE;
        }
        if banderas & INFO_SOLO_LECTURA != 0 {
            info.estado |= en::SOLO_LECTURA;
        }
        if self.vaciar {
            info.sabe |= sabe::VACIAR;
            info.estado |= en::CACHE_ESCRITURA;
        }
        if self.descartar {
            info.sabe |= sabe::DESCARTAR;
            info.descarte.rangos = 1;
            info.descarte.sectores = u32::MAX / 8;
            info.descarte.granularidad = u32::try_from(granularidad).unwrap_or(1);
            info.descarte.alineacion = u32::try_from(desfase).unwrap_or(0);
        }
        let bytes = (self.segmentos * PAGINA) as u32;
        info.limites = Limites {
            sectores: bytes / tamano as u32,
            tramos: self.segmentos as u32,
            bytes_tramo: bytes,
            alineacion: tamano as u32,
            frontera: 0,
            sin_huecos: 0,
            profundidad: RANURAS as u32,
        };
        let cambio = info.sectores != self.info.sectores || info.estado != self.info.estado;
        self.info = info;
        if cambio && self.anunciada {
            self.cambios.push(CambioUnidad::Cambio { id: UNIDAD, info: Box::new(self.info.clone()) });
        }
        Ok(())
    }

    fn desconectar(&mut self) {
        let Some(m) = self.marcha.take() else { return };
        if !self.aparato.retirado()
            && let Err(f) = self.cerrar()
        {
            self.diario.avisar(format!("{}", f));
        }
        if let Err(f) = self.aparato.cerrar_puerto(m.puerto) {
            self.diario.avisar(format!("{}", f));
        }
        if let Err(f) = self.aparato.revocar(&m.concedidas) {
            self.sucias = true;
            self.diario.avisar(format!("{}", f));
        }
    }

    fn anotar(&mut self, linea: String) {
        if self.registro.len() >= 16 {
            self.registro.pop_front();
        }
        self.registro.push_back(linea);
    }

    fn terminar(&mut self, orden: Orden, resultado: Result<Respuesta, FalloOrden>) {
        self.contadores.ordenes += 1;
        if let Err(f) = &resultado {
            self.contadores.errores += 1;
            self.anotar(format!("{}: {}", orden.que.nombre(), f));
        }
        self.terminadas.push(Terminada { id: orden.id, resultado, datos: orden.datos });
    }

    /// Escribe el pedido de una orden en el anillo; `Ok(false)`: no necesita
    /// mandar nada.
    fn armar(&mut self, ranura: usize, orden: &Orden) -> Result<bool, FalloOrden> {
        let por_logico = u64::from(self.info.tamano_sector) / SECTOR;
        let solo_lectura = self.info.estado & en::SOLO_LECTURA != 0;
        if solo_lectura && matches!(orden.que, Que::Escribir { .. } | Que::Descartar(_)) {
            return Err(FalloOrden::nuevo(ClaseFallo::SoloLectura, "el disco es de solo lectura"));
        }
        let Some(m) = self.marcha.as_mut() else {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, "el disco de Xen no está conectado"));
        };
        let mut e = [0u8; ENTRADA];
        e[2..4].copy_from_slice(&self.manija.to_le_bytes());
        e[8..16].copy_from_slice(&(ranura as u64).to_le_bytes());
        let total = self.info.sectores;
        let sector = |lba: u64, n: u64| {
            if lba.checked_add(n).is_none_or(|f| f > total) {
                return Err(FalloOrden::nuevo(ClaseFallo::FueraDeRango, "la orden pasa del final del disco"));
            }
            Ok((lba * por_logico).to_le_bytes())
        };
        match &orden.que {
            Que::Leer { lba, sectores } | Que::Escribir { lba, sectores, .. } => {
                if matches!(orden.que, Que::Escribir { fua: true, .. }) {
                    return Err(FalloOrden::no_soportado("escribir al medio sin vaciar"));
                }
                let lee = matches!(orden.que, Que::Leer { .. });
                e[16..24].copy_from_slice(&sector(*lba, u64::from(*sectores))?);
                let Datos::Bytes(datos) = &orden.datos else {
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "los datos no vienen como bytes"));
                };
                let largo = datos.len();
                if largo == 0 || largo as u64 != u64::from(*sectores) * u64::from(self.info.tamano_sector) {
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "los datos no miden lo que la orden"));
                }
                let cuantos = largo.div_ceil(PAGINA);
                if cuantos > self.segmentos {
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "demasiados datos en una orden"));
                }
                let base = ranura * INDIRECTOS;
                if !lee {
                    self.areas.datos.escribir(base * PAGINA, datos);
                }
                // Cada segmento, una página y sus sectores de 512 en ella.
                let segmento = |i: usize| {
                    let en_pagina = (largo - i * PAGINA).min(PAGINA);
                    let mut s = [0u8; 8];
                    let referencia = m.ref_datos.get(base + i).copied().unwrap_or(0);
                    s[0..4].copy_from_slice(&referencia.to_le_bytes());
                    s[5] = (en_pagina / SECTOR as usize - 1) as u8;
                    s
                };
                let operacion = if lee { OP_LEER } else { OP_ESCRIBIR };
                if cuantos <= DIRECTOS {
                    e[0] = operacion;
                    e[1] = cuantos as u8;
                    for i in 0..cuantos {
                        e[24 + i * 8..32 + i * 8].copy_from_slice(&segmento(i));
                    }
                } else {
                    e[0] = OP_INDIRECTO;
                    e[1] = operacion;
                    e[2..4].copy_from_slice(&(cuantos as u16).to_le_bytes());
                    e[24..26].copy_from_slice(&self.manija.to_le_bytes());
                    for i in 0..cuantos {
                        self.areas.indirectas.escribir(ranura * PAGINA + i * 8, &segmento(i));
                    }
                    let referencia = m.ref_indirectas.get(ranura).copied().unwrap_or(0);
                    e[28..32].copy_from_slice(&referencia.to_le_bytes());
                }
            }
            Que::Vaciar => {
                if !self.vaciar {
                    return Ok(false);
                }
                e[0] = OP_VACIAR;
            }
            Que::Descartar(rangos) => {
                if !self.descartar {
                    return Err(FalloOrden::no_soportado("descartar"));
                }
                let [r] = rangos.as_slice() else {
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "un solo rango por descarte"));
                };
                e[0] = OP_DESCARTAR;
                e[16..24].copy_from_slice(&sector(r.lba, r.sectores)?);
                e[24..32].copy_from_slice(&(r.sectores * por_logico).to_le_bytes());
            }
            Que::Ceros { .. } => return Err(FalloOrden::no_soportado("escribir ceros")),
            Que::Salud => return Err(FalloOrden::no_soportado("leer la salud")),
            Que::Cruda(_) => return Err(FalloOrden::no_soportado("órdenes crudas en un disco de Xen")),
            Que::Medio(_) => return Err(FalloOrden::no_soportado("expulsar o bloquear un disco de Xen")),
        }
        m.anillo.poner(&e);
        Ok(true)
    }

    fn lanzar(&mut self, orden: Orden, repetido: bool) -> Result<(), Orden> {
        let Some(ranura) = self.pedidos.iter().position(Option::is_none) else { return Err(orden) };
        if self.marcha.as_ref().is_none_or(|m| m.anillo.libres() == 0) {
            return Err(orden);
        }
        match self.armar(ranura, &orden) {
            Ok(true) => {
                let plazo = if orden.plazo_ms != 0 { u64::from(orden.plazo_ms) } else { PLAZO_MS };
                self.pedidos[ranura] = Some(Pedido { orden, vence: ahora_ms() + plazo, repetido });
            }
            Ok(false) => self.terminar(orden, Ok(Respuesta::Nada)),
            Err(f) => self.terminar(orden, Err(f)),
        }
        Ok(())
    }

    fn publicar(&mut self) {
        let Some(m) = self.marcha.as_mut() else { return };
        if m.anillo.publicar()
            && let Err(f) = self.aparato.notificar(m.puerto)
        {
            self.diario.avisar(format!("{}", f));
        }
    }

    fn despachar(&mut self) {
        while let Some((orden, repetido)) = self.esperan.pop_front() {
            if let Err(orden) = self.lanzar(orden, repetido) {
                self.esperan.push_front((orden, repetido));
                break;
            }
        }
        self.publicar();
    }

    fn resolver(&mut self, mut p: Pedido, ranura: usize, estado: i16) {
        let resultado = match estado {
            ESTADO_BIEN => match &p.orden.que {
                Que::Leer { sectores, .. } | Que::Escribir { sectores, .. } => {
                    let bytes = u64::from(*sectores) * u64::from(self.info.tamano_sector);
                    if matches!(p.orden.que, Que::Leer { .. }) {
                        self.contadores.sectores_leidos += u64::from(*sectores);
                        if let Datos::Bytes(b) = &mut p.orden.datos {
                            self.areas.datos.leer(ranura * INDIRECTOS * PAGINA, b);
                        }
                    } else {
                        self.contadores.sectores_escritos += u64::from(*sectores);
                    }
                    Ok(Respuesta::Movidos(bytes))
                }
                _ => Ok(Respuesta::Nada),
            },
            ESTADO_NO_ADMITIDO => Err(FalloOrden::no_soportado(p.orden.que.nombre())),
            otro => {
                let clase = if matches!(p.orden.que, Que::Leer { .. }) { ClaseFallo::Medio } else { ClaseFallo::Aparato };
                Err(FalloOrden::nuevo(clase, format!("el dorso de Xen contestó {}", otro)))
            }
        };
        self.terminar(p.orden, resultado);
    }

    fn cosechar(&mut self) {
        loop {
            let Some(m) = self.marcha.as_mut() else { return };
            let hay = match m.anillo.pendientes() {
                Ok(n) => n,
                Err(f) => {
                    let motivo = format!("{}", f);
                    return self.recuperar(&motivo);
                }
            };
            if hay == 0 && !m.anillo.esperar(1) {
                return;
            }
            let Ok(hay) = m.anillo.pendientes() else { continue };
            let respuestas: Vec<[u8; 16]> = (0..hay).map(|_| m.anillo.sacar::<16>()).collect();
            for r in respuestas {
                let id = u64::from_le_bytes([r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7]]);
                let ranura = usize::try_from(id).unwrap_or(usize::MAX);
                let Some(p) = self.pedidos.get_mut(ranura).and_then(Option::take) else { continue };
                self.recuperaciones_seguidas = 0;
                self.resolver(p, ranura, i16::from_le_bytes([r[10], r[11]]));
            }
        }
    }

    /// Cierra, vuelve a conectar y repite una vez lo que estaba dentro.
    fn recuperar(&mut self, motivo: &str) {
        self.contadores.recuperaciones += 1;
        self.recuperaciones_seguidas += 1;
        self.diario.avisar(format!("xen-blkfront: {}: se vuelve a conectar", motivo));
        self.desconectar();
        self.guardar_los_de_dentro(motivo);
        let hecho = if self.recuperaciones_seguidas > 3 {
            Err(Fallo::protocolo("demasiadas reconexiones seguidas"))
        } else {
            self.conectar()
        };
        if let Err(f) = hecho {
            self.diario.avisar(format!("xen-blkfront: {}", f));
            self.caer();
        }
    }

    fn guardar_los_de_dentro(&mut self, motivo: &str) {
        let dentro: Vec<Pedido> = self.pedidos.iter_mut().filter_map(Option::take).collect();
        for p in dentro {
            if p.repetido {
                self.terminar(p.orden, Err(FalloOrden::nuevo(ClaseFallo::Plazo, format!("{}, y ya se había repetido", motivo))));
            } else {
                self.contadores.reintentos += 1;
                self.esperan.push_back((p.orden, true));
            }
        }
    }

    fn caer(&mut self) {
        self.desconectar();
        self.info.estado |= en::CAIDA;
        self.cambios.push(CambioUnidad::Cambio { id: UNIDAD, info: Box::new(self.info.clone()) });
        let mut dentro: Vec<Orden> = self.pedidos.iter_mut().filter_map(Option::take).map(|p| p.orden).collect();
        dentro.extend(self.esperan.drain(..).map(|(o, _)| o));
        for orden in dentro {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Aparato, "el disco de Xen no responde")));
        }
    }

    fn dorso_cambio(&mut self) -> Result<(), Fallo> {
        if self.aparato.retirado() {
            self.ausente = true;
            self.caer();
            self.cambios.push(CambioUnidad::Retirada { id: UNIDAD, motivo: String::from("Xen retiró el disco") });
            return Ok(());
        }
        match self.estado_del_dorso()? {
            CERRANDO | CERRADO if self.marcha.is_some() => {
                self.diario.avisar("el dorso de Xen cerró el disco");
                self.caer();
                Ok(())
            }
            CONECTADO if self.marcha.is_some() => self.leer_unidad(),
            ESPERANDO if self.marcha.is_none() => {
                self.info.estado &= !en::CAIDA;
                self.conectar()
            }
            _ => Ok(()),
        }
    }
}

impl Comun for Disco {
    fn describir(&self) -> String {
        format!(
            "Disco de Xen {}: {} sectores de {} bytes, {} segmentos por pedido{}",
            self.manija,
            self.info.sectores,
            self.info.tamano_sector,
            self.segmentos,
            if self.marcha.is_some() { "" } else { " (desconectado)" }
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let fin = ahora_ms() + 5_000;
        while self.pedidos.iter().any(Option::is_some) && ahora_ms() < fin {
            self.cosechar();
            espera::pausa_ms(1);
        }
        self.desconectar();
        if self.pedidos.iter().any(Option::is_some) {
            notas.push(String::from("quedaban pedidos: se repetirán al volver"));
            self.guardar_los_de_dentro("al dormir");
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.conectar()?;
        self.suspendido = false;
        self.despachar();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorAlmacenamiento for Disco {
    fn dma(&self) -> Option<Dma> {
        None
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        if self.suspendido {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Suspendido, "el disco está suspendido")));
            return Ok(());
        }
        if orden.unidad != UNIDAD || self.ausente {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "no hay esa unidad")));
            return Ok(());
        }
        if self.info.estado & en::CAIDA != 0 {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Aparato, "el disco no responde")));
            return Ok(());
        }
        if !self.esperan.is_empty() {
            return Err(orden);
        }
        self.lanzar(orden, false)
    }

    fn empujar(&mut self) {
        self.publicar();
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) {
        if self.suspendido || self.ausente {
            return;
        }
        if numero == AVISO_DORSO {
            if let Err(f) = self.dorso_cambio() {
                self.diario.avisar(format!("xen-blkfront: {}", f));
            }
        } else {
            self.contadores.interrupciones += 1;
        }
        self.cosechar();
        self.despachar();
    }

    fn revisar(&mut self) {
        if self.suspendido || self.ausente {
            return;
        }
        self.cosechar();
        let ahora = ahora_ms();
        if self.pedidos.iter().flatten().any(|p| p.vence <= ahora) {
            self.recuperar("un pedido no terminó a tiempo");
        }
        self.despachar();
    }

    fn novedades(&mut self) -> Novedades {
        if !self.anunciada {
            self.anunciada = true;
            self.cambios.insert(0, CambioUnidad::Nueva { id: UNIDAD, info: Box::new(self.info.clone()) });
        }
        Novedades {
            terminadas: core::mem::take(&mut self.terminadas),
            cambios: core::mem::take(&mut self.cambios),
            ofrecidos: Vec::new(),
        }
    }

    fn contadores(&self, _id: u32) -> Contadores {
        self.contadores.clone()
    }

    fn registro(&self, _id: u32) -> Vec<String> {
        self.registro.iter().cloned().collect()
    }
}

impl Drop for Disco {
    fn drop(&mut self) {
        self.desconectar();
    }
}
