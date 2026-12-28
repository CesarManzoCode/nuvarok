//! Cómo se lanzan los manejadores de aparatos (`disco`, `usb`, `red`,
//! `sonido`, `video`, `buses`, `wifi`, `impresion`): los que manejan aparatos de un mismo grupo de aislamiento de la
//! IOMMU corren juntos en un `anfitrion`, que es el único dueño del grupo; los
//! demás corren como programa propio.
//!
//! El reparto sale de la lista del administrador (`anfitrion::planificar`):
//! cada manejador dice qué aparatos maneja (por clase: AHCI, xHCI, HD Audio,
//! gráfica AMD) o de qué familias de controladores del catálogo es (`red`), y los
//! que comparten algún grupo quedan en el mismo proceso. Cada sección de pruebas de un manejador pide aquí su canal de
//! servicio con `tomar`: si el manejador corre en un anfitrión que todavía no
//! se lanzó, se lanza entonces con todos los de su conjunto (cada sección
//! conserva el lugar que tenía en el orden de las pruebas); si ya corre, se le
//! entrega el canal que quedó guardado. Las secciones siguen ejercitando cada
//! manejador por su canal de servicio, igual que cuando corría solo.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use administrador::{Cliente as ClienteAdministrador, EntradaAparato};
use anfitrion::{Asignador, Cuando, MANEJADORES, aparatos_de, planificar};
use biblioteca as nv;
use controlador::catalogo::{self, Cliente as Catalogo};
use nv::entrada::ProgramaInicial;
use nv::canal::Adjunto;
use nv::interfaz::{TipoRecurso, papel};
use nv::lanzar::{Archivo, Entrega, Lanzado, lanzar};
use nv::tiempo::Instante;
use nv::{Canal, Error, Manija};

use super::administrador::Prueba as Administrador;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, dice, exigir};

/// El que además de su aparato tiene clientes: `sistema`, para los módems.
const BUSES: &str = entorno::sistema::recibe::BUSES;

/// Un proceso lanzado y los manejadores (índices de `MANEJADORES`) que corren
/// en él.
struct Corriendo {
    manejadores: Vec<usize>,
    lanzado: Lanzado,
}

/// Le da a un servicio que corre el extremo de una conexión que un cliente suyo ya
/// tiene.
pub type Unir = Box<dyn Fn(&Canal) -> Result<(), Falla> + Send>;

/// Como se abre otra conexión con un servicio de `entorno`: un mensaje
/// `CONECTAR` con el extremo que se le da.
fn unir_por_conectar(primera: &Canal, suyo: &Canal) -> Result<(), Falla> {
    // Las respuestas de las veces anteriores.
    while primera.leer().is_ok() {}
    let mut pedido = [0u8; 8];
    pedido[4..].copy_from_slice(&entorno::llamar::CONECTAR.to_le_bytes());
    primera.escribir_duplicando(&pedido, &[Adjunto::igual(suyo.manija())]).en("CanalEscribir: CONECTAR")
}

/// El reparto de los manejadores en procesos y lo que ya se lanzó.
pub struct Manejadores {
    /// Conjuntos de manejadores por proceso (`anfitrion::planificar`).
    plan: Vec<Vec<usize>>,
    lanzados: Vec<Corriendo>,
    /// Extremos de cliente de los canales de servicio de manejadores que
    /// ya corren (en un anfitrión) y cuya sección todavía no los pidió.
    canales: Vec<(usize, Canal)>,
    /// El catálogo de controladores, para los que usan módulos.
    catalogo: Option<Arc<Catalogo>>,
    asignador: Asignador,
    /// Los servicios de los que otros manejadores son clientes, desde `ya_corre`.
    servicios: Vec<(&'static str, Unir)>,
    /// Los extremos de los que todavía no corren: sus clientes van en un anfitrión
    /// que arrancó antes.
    por_unir: Vec<(&'static str, Canal)>,
    /// Hay una tarjeta Wi-Fi con límites en las variables de UEFI (`wifi::del_equipo`).
    wifi_del_equipo: bool,
}

/// Lo que recibe una sección cuando pide su manejador.
pub struct Entregado {
    /// El extremo de cliente del canal de servicio del manejador.
    pub canal: Canal,
    /// El proceso donde corre (el del manejador o el de su anfitrión).
    pub proceso: u64,
    /// Qué se hizo para tenerlo corriendo.
    pub que: String,
    /// Lo medido al lanzar.
    pub medido: String,
}

fn direccion(d: u32) -> String {
    format!("{:04x}:{:02x}:{:02x}.{}", d >> 16, (d >> 8) & 0xff, (d >> 3) & 0x1f, d & 7)
}

fn nombres(plan_de: &[usize]) -> String {
    let n: Vec<&str> = plan_de.iter().map(|&i| MANEJADORES[i].nombre).collect();
    n.join(", ")
}

/// Una conexión con el administrador para el proceso que se lanza.
fn conexion(administrador: Option<&Administrador>) -> Result<Option<Canal>, Falla> {
    administrador.map(|a| a.conexion_para_otro()).transpose()
}

/// Agrega lo que el manejador pide además de sus canales: sus recursos y sus
/// archivos del paquete de arranque.
fn entregar_lo_suyo(ctx: &Ctx, programas: &[ProgramaInicial], indice: usize, wifi_del_equipo: bool, entregas: &mut Vec<Entrega>) -> Result<(), Falla> {
    let m = &MANEJADORES[indice];
    if wifi_del_equipo && m.nombre == wifi::NOMBRE_CANAL {
        // Solo lo leído: el servicio no recibe el recurso de las variables de UEFI.
        let raiz = ctx.raiz()?;
        let memoria = wifi::del_equipo::reunir(raiz.derivar(TipoRecurso::VariablesEfi), raiz.derivar(TipoRecurso::Acpi)).en("reunir lo que el equipo dice del Wi-Fi")?;
        entregas.push(Entrega { manija: memoria.en_manija(), papel: papel::PROGRAMA, indice: 0, nombre: String::from(wifi::del_equipo::ARCHIVO) });
    }
    if m.nombre == sonido::NOMBRE_CANAL {
        // Igual que al wifi: la tabla y las variables que usa, sin los recursos.
        let raiz = ctx.raiz()?;
        let archivos = sonido::del_equipo::reunir(
            raiz.derivar(TipoRecurso::VariablesEfi),
            raiz.derivar(TipoRecurso::Acpi),
            raiz.derivar(TipoRecurso::MemoriaFisica),
        )
        .en("reunir lo que el sonido usa del equipo")?;
        for (nombre, memoria) in archivos {
            entregas.push(Entrega { manija: memoria.en_manija(), papel: papel::PROGRAMA, indice: 0, nombre: String::from(nombre) });
        }
    }
    for &(tipo, nombre) in m.recursos {
        let recurso = ctx.raiz()?.derivar(tipo).en("RecursoDerivar")?;
        entregas.push(Entrega { manija: recurso.en_manija(), papel: papel::RECURSO, indice: tipo as u32, nombre: String::from(nombre) });
    }
    for p in programas.iter().filter(|p| (m.archivos)(&p.nombre)) {
        let manija = p.memoria.manija().duplicar_igual().en("ManijaDuplicar")?;
        entregas.push(Entrega { manija, papel: papel::PROGRAMA, indice: p.indice, nombre: p.nombre.clone() });
    }
    Ok(())
}

impl Manejadores {
    /// Cada manejador en su propio programa, sin mirar los grupos.
    fn sueltos(catalogo: Option<Arc<Catalogo>>) -> Manejadores {
        Manejadores {
            plan: (0..MANEJADORES.len()).map(|i| vec![i]).collect(),
            lanzados: Vec::new(),
            canales: Vec::new(),
            asignador: Asignador::nuevo(catalogo.clone()),
            catalogo,
            servicios: Vec::new(),
            por_unir: Vec::new(),
            wifi_del_equipo: false,
        }
    }

    /// El reparto, sin probarlo.
    pub fn repartir(administrador: &Administrador, catalogo: Option<Arc<Catalogo>>) -> Result<Manejadores, Falla> {
        let (lista, _) = administrador.listar_actual()?;
        let mut m = Manejadores::sueltos(catalogo);
        m.plan = planificar(&lista, &m.asignador);
        m.wifi_del_equipo = wifi::del_equipo::hace_falta(&lista);
        Ok(m)
    }

    /// Pide la lista al administrador y reparte los manejadores en procesos.
    /// Sin administrador cada manejador queda solo (y su sección dirá que sin
    /// administrador no tiene de dónde tomar sus aparatos).
    pub fn planificar(informe: &mut Informe, administrador: Option<&Administrador>, catalogo: Option<Arc<Catalogo>>) -> Manejadores {
        informe.seccion("manejadores de aparatos: qué comparte grupo de aislamiento");
        let mut m = Manejadores::sueltos(catalogo);
        informe.probar_con("Reparto de los manejadores en procesos (grupos de aislamiento de sus aparatos)", |detalle| {
            let admin = administrador.ok_or_else(|| {
                Falla::con_error(
                    "el administrador de aparatos no está corriendo: sin su lista no se sabe qué grupos comparten los manejadores; cada uno queda solo",
                    Error::EstadoIncorrecto,
                )
            })?;
            let (lista, _) = admin.listar_actual()?;
            for (i, manejador) in MANEJADORES.iter().enumerate() {
                let suyos = aparatos_de(&lista, i, &m.asignador);
                if suyos.is_empty() {
                    detalle.push(format!("{}: ningún aparato en la lista del administrador", manejador.nombre));
                    continue;
                }
                let texto: Vec<String> = suyos
                    .iter()
                    .map(|a| format!("{} {} ({:04x}:{:04x}, grupo {})", a.nombre(), direccion(a.direccion), a.fabricante, a.aparato, a.grupo))
                    .collect();
                detalle.push(format!("{}: {}", manejador.nombre, texto.join("; ")));
            }
            m.plan = planificar(&lista, &m.asignador);
            m.wifi_del_equipo = wifi::del_equipo::hace_falta(&lista);
            let mut juntos = 0;
            for conjunto in &m.plan {
                if conjunto.len() > 1 {
                    juntos += 1;
                    detalle.push(format!("anfitrión con {}: comparten grupo de aislamiento", nombres(conjunto)));
                } else {
                    detalle.push(format!("{}: programa propio", nombres(conjunto)));
                }
            }
            let total: usize = m.plan.iter().map(|c| c.len()).sum();
            exigir(total == MANEJADORES.len(), || format!("el reparto cubre {} de {} manejadores", total, MANEJADORES.len()))?;
            Ok(dice(
                "comparó los grupos de aislamiento de los aparatos de cada manejador",
                format!("{} procesos para {} manejadores, {} anfitriones", m.plan.len(), MANEJADORES.len(), juntos),
            ))
        });
        m
    }

    /// El proceso lanzado que corre el manejador `nombre` (el suyo, o el
    /// `anfitrion` si comparte grupo de aislamiento con otros); `None` si todavía
    /// no se lanzó. Es el que hay que dejar sin congelar al hibernar (`hibernar`
    /// con `NO_CONGELAR`): congelar el proceso congela a todos los manejadores
    /// que corren en él.
    pub fn lanzado_de(&self, nombre: &str) -> Option<&Lanzado> {
        let indice = anfitrion::indice_de(nombre)?;
        self.lanzados.iter().find(|c| c.manejadores.contains(&indice)).map(|c| &c.lanzado)
    }

    /// Los nombres de todos los manejadores que corren en el mismo proceso que `nombre`.
    pub fn con_quien_corre(&self, nombre: &str) -> Vec<&'static str> {
        let Some(indice) = anfitrion::indice_de(nombre) else { return Vec::new() };
        match self.lanzados.iter().find(|c| c.manejadores.contains(&indice)) {
            Some(c) => c.manejadores.iter().map(|&i| MANEJADORES[i].nombre).collect(),
            None => Vec::new(),
        }
    }

    /// El proceso donde corre un manejador ya lanzado.
    fn proceso_de(&self, indice: usize) -> Result<u64, Falla> {
        let c = self
            .lanzados
            .iter()
            .find(|c| c.manejadores.contains(&indice))
            .ok_or_else(|| Falla::texto(format!("{} no está corriendo", MANEJADORES[indice].nombre)))?;
        c.lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")
    }

    /// El canal de servicio del manejador `nombre`, lanzando lo que haga falta:
    /// su programa propio, o el anfitrión con todos los manejadores de su
    /// conjunto si comparte grupo con otros.
    pub fn tomar(
        &mut self,
        ctx: &Ctx,
        programas: &[ProgramaInicial],
        administrador: Option<&Administrador>,
        nombre: &str,
    ) -> Result<Entregado, Falla> {
        self.tomar_con_servicio(ctx, programas, administrador, nombre, &mut || Ok(None))
    }

    /// Como `tomar`, para un manejador que es cliente de otro (`Manejador::cliente_de`,
    /// `usb` de `red`): `conectar_servicio` abre una conexión con el servicio de
    /// ese otro, y solo se llama si el manejador corre como programa propio (se la
    /// pasa en su mensaje inicial). Si corre en un anfitrión, los une el anfitrión
    /// o, si el otro está en otro proceso, `ya_corre`.
    pub fn tomar_con_servicio(
        &mut self,
        ctx: &Ctx,
        programas: &[ProgramaInicial],
        administrador: Option<&Administrador>,
        nombre: &str,
        conectar_servicio: &mut dyn FnMut() -> Result<Option<Canal>, Falla>,
    ) -> Result<Entregado, Falla> {
        let indice = anfitrion::indice_de(nombre).ok_or_else(|| Falla::texto(format!("«{}» no es un manejador conocido", nombre)))?;
        if let Some(k) = self.canales.iter().position(|(i, _)| *i == indice) {
            let (_, canal) = self.canales.remove(k);
            let proceso = self.proceso_de(indice)?;
            let anfitrion = self.lanzados.iter().find(|c| c.manejadores.contains(&indice)).map(|c| nombres(&c.manejadores)).unwrap_or_default();
            return Ok(Entregado {
                canal,
                proceso,
                que: format!("tomó su canal de servicio del anfitrión que ya lo corre ({})", anfitrion),
                medido: format!("proceso {}", proceso),
            });
        }
        if self.lanzados.iter().any(|c| c.manejadores.contains(&indice)) {
            return Err(Falla::texto(format!("el canal de servicio de «{}» ya se entregó", nombre)));
        }
        let conjunto: Vec<usize> = self
            .plan
            .iter()
            .find(|c| c.contains(&indice))
            .cloned()
            .ok_or_else(|| Falla::texto(format!("«{}» no está en el reparto de manejadores", nombre)))?;
        if conjunto.len() == 1 {
            self.lanzar_solo(ctx, programas, conexion(administrador)?, indice, conectar_servicio)
        } else {
            self.lanzar_anfitrion(ctx, programas, conexion(administrador)?, indice, conjunto)
        }
    }

    /// El servicio `nombre` ya corre y `unir` le da conexiones; con `None`, no
    /// corre y sus clientes lo ven cerrado.
    pub fn ya_corre(&mut self, nombre: &'static str, unir: Option<Unir>) -> Result<(), Falla> {
        let mut resultado = Ok(());
        for (_, canal) in self.por_unir.extract_if(.., |(s, _)| *s == nombre) {
            if let Some(f) = unir.as_ref().and_then(|u| u(&canal).err()) {
                resultado = Err(f);
            }
        }
        if let Some(u) = unir {
            self.servicios.push((nombre, u));
        }
        resultado
    }

    /// El extremo de cliente de una conexión con `servicio`. Si todavía no corre, lo
    /// que se le pida espera en el canal hasta `ya_corre`.
    fn enlazar(&mut self, servicio: &'static str) -> Result<Canal, Falla> {
        let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
        match self.servicios.iter().find(|(s, _)| *s == servicio) {
            Some((_, unir)) => unir(&suyo)?,
            None => self.por_unir.push((servicio, suyo)),
        }
        Ok(nuestro)
    }

    /// Una conexión con el catálogo para el proceso, si alguno de los suyos usa
    /// módulos.
    fn entregar_catalogo(&self, conjunto: &[usize], entregas: &mut Vec<Entrega>) -> Result<(), Falla> {
        if let Some(c) = &self.catalogo
            && conjunto.iter().any(|&i| !MANEJADORES[i].familias.is_empty())
        {
            let canal = c.conectar_canal().map_err(|f| Falla::texto(format!("catálogo: CONECTAR: {}", f)))?;
            entregas.push(Entrega { manija: canal.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(catalogo::NOMBRE_CANAL) });
        }
        Ok(())
    }

    /// Lanza los manejadores que esperan un aparato (no `Cuando::Siempre`), tienen
    /// alguno en la lista y todavía no corren. Su canal queda para quien lo pida con
    /// `tomar`, o para quienes ya le hablaban. Devuelve lo que no se pudo.
    pub fn lanzar_con_aparato(
        &mut self,
        ctx: &Ctx,
        programas: &[ProgramaInicial],
        administrador: &ClienteAdministrador,
        lista: &[EntradaAparato],
    ) -> Vec<Falla> {
        let mut fallas = Vec::new();
        self.asignador.aprender(administrador, lista);
        for (i, m) in MANEJADORES.iter().enumerate() {
            if m.cuando == Cuando::Siempre
                || self.lanzados.iter().any(|c| c.manejadores.contains(&i))
                || aparatos_de(lista, i, &self.asignador).is_empty()
            {
                continue;
            }
            if let Err(f) = self.lanzar_en_uso(ctx, programas, administrador, i) {
                fallas.push(Falla::texto(format!("lanzar «{}», que tiene un aparato: {}", m.nombre, f)));
            }
        }
        fallas
    }

    /// Lanza el manejador `i` con la máquina ya encendida.
    fn lanzar_en_uso(&mut self, ctx: &Ctx, programas: &[ProgramaInicial], administrador: &ClienteAdministrador, i: usize) -> Result<(), Falla> {
        let m = &MANEJADORES[i];
        // El reparto es el del arranque: uno que entonces no tenía aparatos va solo.
        let conjunto = self.plan.iter().find(|c| c.contains(&i)).cloned().unwrap_or_else(|| vec![i]);
        let canal = administrador.conectar_canal().en("administrador: CONECTAR")?;
        let entregado = if conjunto.len() == 1 {
            // Los que se lanzan a pedido necesitan además el servicio del que son
            // clientes (`impresion` de `red`); los otros siguen como estaban.
            let mut enlace = match m.cliente_de {
                Some(s) if m.cuando == Cuando::ConAparatoOPedido || m.nombre == BUSES => Some(self.enlazar(s)?),
                _ => None,
            };
            self.lanzar_solo(ctx, programas, Some(canal), i, &mut || Ok(enlace.take()))?
        } else {
            self.lanzar_anfitrion(ctx, programas, Some(canal), i, conjunto)?
        };
        self.canales.push((i, entregado.canal));
        // Por el canal de `buses` se le dan conexiones: nadie lo toma.
        if m.cuando == Cuando::ConAparatoOPedido || m.nombre == BUSES { self.atender_pedido(i) } else { Ok(()) }
    }

    /// Si el manejador a pedido `i` corre, su canal es desde ahora por donde se le
    /// dan las conexiones que otros ya tienen.
    fn atender_pedido(&mut self, i: usize) -> Result<(), Falla> {
        let Some(k) = self.canales.iter().position(|(j, _)| *j == i) else { return Ok(()) };
        let (_, primera) = self.canales.remove(k);
        self.ya_corre(MANEJADORES[i].nombre, Some(Box::new(move |suyo: &Canal| unir_por_conectar(&primera, suyo))))
    }

    /// La conexión con un manejador `ConAparatoOPedido` antes de saber si hará
    /// falta, y una manija del otro extremo: es legible cuando el cliente pide algo.
    pub fn a_pedido(&mut self, nombre: &'static str) -> Result<(Canal, Manija), Falla> {
        // Pudo lanzarse ya, sin que nadie tomara su canal.
        if let Some(i) = anfitrion::indice_de(nombre)
            && MANEJADORES[i].cuando == Cuando::ConAparato
        {
            self.atender_pedido(i)?;
        }
        let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
        let aviso = suyo.manija().duplicar_igual().en("ManijaDuplicar")?;
        match self.servicios.iter().find(|(s, _)| *s == nombre) {
            Some((_, unir)) => unir(&suyo)?,
            None => self.por_unir.push((nombre, suyo)),
        }
        Ok((nuestro, aviso))
    }

    /// Alguien le habló a `nombre`: lo lanza si no corre y le da las conexiones que
    /// lo esperan. Si no se puede, los que esperaban ven su conexión cerrada.
    pub fn lanzar_pedido(
        &mut self,
        ctx: &Ctx,
        programas: &[ProgramaInicial],
        administrador: &ClienteAdministrador,
        nombre: &'static str,
    ) -> Result<(), Falla> {
        let indice = anfitrion::indice_de(nombre).ok_or_else(|| Falla::texto(format!("«{}» no es un manejador conocido", nombre)))?;
        if self.lanzados.iter().any(|c| c.manejadores.contains(&indice)) {
            return Ok(());
        }
        let hecho = self.lanzar_en_uso(ctx, programas, administrador, indice);
        if hecho.is_err() {
            self.por_unir.retain(|(s, _)| *s != nombre);
        }
        hecho
    }

    fn lanzar_solo(
        &mut self,
        ctx: &Ctx,
        programas: &[ProgramaInicial],
        administrador: Option<Canal>,
        indice: usize,
        conectar_servicio: &mut dyn FnMut() -> Result<Option<Canal>, Falla>,
    ) -> Result<Entregado, Falla> {
        let m = &MANEJADORES[indice];
        let programa = programas
            .iter()
            .find(|p| p.nombre == m.archivo)
            .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", m.archivo), Error::NoEncontrado))?;
        let largo = programa.memoria.tamano().en("MemoriaTamano")?;
        let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
        let mut entregas = vec![Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(m.nombre) }];
        // El recurso de energía: el manejador se suscribe a los eventos
        // (`biblioteca::energia`) para volver a tomar su aparato al reanudar.
        let energia = ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
        entregas.push(Entrega {
            manija: energia.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Energia as u32,
            nombre: String::from(nv::energia::NOMBRE_ENTREGA),
        });
        let con_admin = match administrador {
            Some(canal) => {
                entregas.push(Entrega { manija: canal.en_manija(), papel: papel::CANAL, indice: 1, nombre: String::from(m.canal_administrador) });
                true
            }
            None => false,
        };
        entregar_lo_suyo(ctx, programas, indice, self.wifi_del_equipo, &mut entregas)?;
        self.entregar_catalogo(&[indice], &mut entregas)?;
        // La conexión con el servicio del que es cliente (`usb` de `red`), si la hay.
        let con_servicio = match (m.cliente_de, conectar_servicio()?) {
            (Some(servicio), Some(canal)) => {
                entregas.push(Entrega { manija: canal.en_manija(), papel: papel::CANAL, indice: 2, nombre: String::from(servicio) });
                m.cliente_de
            }
            _ => None,
        };
        let inicio = Instante::ahora();
        let archivo = Archivo { nombre: m.archivo, memoria: &programa.memoria, desplazamiento: 0, largo };
        let lanzado = lanzar(ctx.grupo()?, m.nombre, &archivo, &[], entregas)
            .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
        let tardo = inicio.transcurrido();
        let proceso = lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
        let medido = format!(
            "proceso {} cargado en {:#x} (entrada {:#x}) en {}; {} KiB de ELF; programa propio{}{}",
            proceso,
            lanzado.cargado.base,
            lanzado.cargado.entrada,
            tardo,
            largo / 1024,
            if con_admin { "" } else { ", sin conexión con el administrador" },
            match con_servicio {
                Some(s) => format!(", con conexión al servicio {}", s),
                None => String::new(),
            }
        );
        self.lanzados.push(Corriendo { manejadores: vec![indice], lanzado });
        Ok(Entregado {
            canal: nuestro,
            proceso,
            que: format!("cargó {} con su canal de servicio y una conexión con el administrador, y lo arrancó", m.archivo),
            medido,
        })
    }

    fn lanzar_anfitrion(
        &mut self,
        ctx: &Ctx,
        programas: &[ProgramaInicial],
        administrador: Option<Canal>,
        indice: usize,
        conjunto: Vec<usize>,
    ) -> Result<Entregado, Falla> {
        let programa = programas
            .iter()
            .find(|p| p.nombre == anfitrion::ARCHIVO)
            .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", anfitrion::ARCHIVO), Error::NoEncontrado))?;
        let largo = programa.memoria.tamano().en("MemoriaTamano")?;
        let mut entregas: Vec<Entrega> = Vec::new();
        let mut nuestros: Vec<(usize, Canal)> = Vec::new();
        for (k, &i) in conjunto.iter().enumerate() {
            let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
            entregas.push(Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: k as u32, nombre: String::from(MANEJADORES[i].nombre) });
            nuestros.push((i, nuestro));
        }
        if let Some(canal) = administrador {
            entregas.push(Entrega {
                manija: canal.en_manija(),
                papel: papel::CANAL,
                indice: conjunto.len() as u32,
                nombre: String::from(anfitrion::NOMBRE_CANAL_ADMINISTRADOR),
            });
        }
        // Una sola suscripción de energía para todo el proceso: el anfitrión
        // reparte los eventos a sus manejadores (`biblioteca::energia`).
        let energia = ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
        entregas.push(Entrega {
            manija: energia.en_manija(),
            papel: papel::RECURSO,
            indice: TipoRecurso::Energia as u32,
            nombre: String::from(nv::energia::NOMBRE_ENTREGA),
        });
        for &i in &conjunto {
            entregar_lo_suyo(ctx, programas, i, self.wifi_del_equipo, &mut entregas)?;
        }
        self.entregar_catalogo(&conjunto, &mut entregas)?;
        // Los que son clientes de un servicio que corre en otro proceso.
        for &i in &conjunto {
            if let Some(servicio) = MANEJADORES[i].cliente_de
                && !conjunto.iter().any(|&j| MANEJADORES[j].nombre == servicio)
            {
                let manija = self.enlazar(servicio)?.en_manija();
                entregas.push(Entrega { manija, papel: papel::CANAL, indice: i as u32, nombre: anfitrion::enlace_de(MANEJADORES[i].nombre) });
            }
        }
        let inicio = Instante::ahora();
        let archivo = Archivo { nombre: anfitrion::ARCHIVO, memoria: &programa.memoria, desplazamiento: 0, largo };
        let lanzado = lanzar(ctx.grupo()?, anfitrion::NOMBRE_PROCESO, &archivo, &[], entregas)
            .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
        let tardo = inicio.transcurrido();
        let proceso = lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?;
        let medido = format!(
            "proceso {} cargado en {:#x} (entrada {:#x}) en {}; {} KiB de ELF; anfitrión de {}",
            proceso,
            lanzado.cargado.base,
            lanzado.cargado.entrada,
            tardo,
            largo / 1024,
            nombres(&conjunto)
        );
        let lista = nombres(&conjunto);
        self.lanzados.push(Corriendo { manejadores: conjunto, lanzado });
        let mut pedido: Option<Canal> = None;
        for (i, canal) in nuestros {
            if i == indice {
                pedido = Some(canal);
            } else {
                self.canales.push((i, canal));
            }
        }
        let canal = pedido.ok_or_else(|| Falla::texto("el conjunto del anfitrión no trae el manejador pedido"))?;
        Ok(Entregado {
            canal,
            proceso,
            que: format!(
                "cargó {} con los canales de servicio de {} y una conexión con el administrador (comparten grupo de aislamiento: un solo dueño), y lo arrancó",
                anfitrion::ARCHIVO,
                lista
            ),
            medido,
        })
    }
}
