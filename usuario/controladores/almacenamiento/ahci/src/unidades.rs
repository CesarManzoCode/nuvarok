//! El controlador AHCI como `ControladorAlmacenamiento`: cada puerto (o cada
//! lugar de un multiplicador) es una unidad.
//!
//! Las órdenes se hacen enteras dentro de `encolar`: `ahci.rs` reparte cada una
//! en una tanda que llena la cola del disco y espera a que termine.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Aparato, eprintln};
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, Aviso, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, Cruda, Datos, FalloOrden, IdUnidad, InfoUnidad, Limites,
    LimitesDescarte, Lugar, Novedades, Orden, Que, Reanudacion, Respuesta, RespuestaCruda, Sentido, Terminada, TipoUnidad, Transporte, estado, sabe,
};
use controlador::{Causa, Con, Contexto, Fallo, espera};
use controlador::pci::Dma;
use nvme_oculto::Grupo;
use scsi::{Accion, UnidadScsi};

use crate::ahci::caliente::Suceso;
use crate::ahci::{self, Controlador, MAX_PRD, PuertoSata, Tramo, modo_irq, tipo_disco};
use crate::rarezas::Rarezas;

/// Cada cuánto se le pregunta a una óptica por su medio.
const ESPERA_MEDIO: Duracion = Duracion::desde_s(2);
/// Una que tiene sectores de 2048 y a la que no conviene pedirle más de una vez.
const SECTORES_OPTICA: u32 = 64;
/// El tipo de INQUIRY de lo que no se sabe qué es.
const TIPO_DESCONOCIDO: u8 = 0x1f;
const INTEL: u16 = 0x8086;

struct Unidad {
    id: IdUnidad,
    info: InfoUnidad,
    /// Lo SCSI de una ATAPI.
    scsi: Option<UnidadScsi>,
    ultimo_medio: Instante,
}

pub struct Ahci {
    /// Los NVMe que un Intel con RST metió detrás de esta AHCI, si hay. Van antes
    /// que ella para soltarse primero: al irse, ella apaga el bus maestro.
    ocultos: Option<Grupo>,
    controlador: Controlador,
    dma: Dma,
    unidades: Vec<Unidad>,
    siguiente: IdUnidad,
    novedades: Novedades,
    ausente: bool,
    suspendido: bool,
}

// SEGURIDAD: los `Rc` y las celdas de `ahci` se comparten solo entre el
// controlador y sus puertos, que van todos dentro de este valor y ninguna
// función los deja salir: pasan juntos de un hilo a otro y se usan de a uno.
unsafe impl Send for Ahci {}

fn fallo(f: ahci::Fallo) -> Fallo {
    Fallo::nuevo(Causa::Sistema(f.error), format!("{}", f))
}

pub fn iniciar(contexto: Contexto) -> Result<Ahci, Fallo> {
    let Contexto { nombre, aparato, identidad, dato, .. } = contexto;
    let aparato = aparato.pci()?;
    // Fabricante y aparato: los dos primeros valores de una identidad PCI.
    let rarezas = Rarezas::de(dato, identidad.valores[0] as u16, identidad.valores[1] as u16);
    let mut controlador = Controlador::abrir(aparato, &nombre, rarezas).map_err(fallo)?;
    let dma = Dma::nuevo(controlador.aparato(), rarezas.bits(controlador.comp.s64a))?;
    let ocultos = if identidad.valores[0] as u16 == INTEL { abrir_ocultos(&mut controlador, &dma) } else { None };
    let mut a = Ahci { controlador, dma, ocultos, unidades: Vec::new(), siguiente: 1, novedades: Novedades::default(), ausente: false, suspendido: false };
    a.anunciar();
    a.recoger_ocultos();
    Ok(a)
}

/// Los NVMe que esconde RST. Un fallo no quita los discos SATA.
fn abrir_ocultos(controlador: &mut Controlador, dma: &Dma) -> Option<Grupo> {
    let otra = || Ok(Aparato::desde_manija(controlador.aparato().duplicar_igual().con("duplicar la manija de la AHCI")?));
    let (grupo, fallos) = match nvme_oculto::rst::abrir(otra, dma) {
        Ok(r) => r,
        Err(f) => {
            eprintln!("disco: {}: no se pudieron buscar NVMe remapeados: {}", controlador.descripcion, f);
            controlador.notas.push(format!("no se pudieron buscar NVMe remapeados: {}", f));
            return None;
        }
    };
    for f in fallos {
        eprintln!("disco: {}: {}", controlador.descripcion, f);
        controlador.notas.push(f);
    }
    (!grupo.vacio()).then_some(grupo)
}

impl Ahci {
    /// Un puerto por el número de su unidad.
    fn puerto(&mut self, id: IdUnidad) -> Option<&mut PuertoSata> {
        self.controlador.puertos.iter_mut().find(|p| p.unidad == id)
    }

    /// Anuncia los puertos que todavía no tienen unidad.
    fn anunciar(&mut self) {
        let aviso = match self.controlador.comp.modo_interrupcion.get() {
            modo_irq::MSIX => Aviso::MsiX,
            modo_irq::MSI => Aviso::Msi,
            modo_irq::LINEA => Aviso::Linea,
            _ => Aviso::Sondeo,
        };
        for p in self.controlador.puertos.iter_mut().filter(|p| p.unidad == 0) {
            let id = self.siguiente;
            self.siguiente = self.siguiente.wrapping_add(1).max(1);
            p.unidad = id;
            let base = InfoUnidad { aviso, ..info_de(p) };
            let mut u = Unidad { id, info: base.clone(), scsi: None, ultimo_medio: Instante::ahora() };
            if p.atapi().is_some() {
                let rarezas = scsi::Rarezas { modo10: true, sin_ata: true, ..scsi::Rarezas::default() };
                match UnidadScsi::descubrir(p, base, rarezas, 0) {
                    Ok(Some(s)) => {
                        u.info = s.info.clone();
                        u.scsi = Some(s);
                    }
                    Ok(None) => u.info.notas.push(String::from("INQUIRY dice que no hay nada en la unidad")),
                    Err(f) => {
                        let texto = format!("no se pudo reconocer la unidad ATAPI: {}", f);
                        eprintln!("{}: {}", p.nombre(), texto);
                        p.anotar_externo(texto.clone());
                        u.info.estado |= estado::CAIDA;
                        u.info.notas.push(texto);
                    }
                }
            }
            self.novedades.cambios.push(CambioUnidad::Nueva { id, info: Box::new(u.info.clone()) });
            self.unidades.push(u);
        }
    }

    /// Pasa lo que tengan los NVMe escondidos.
    fn recoger_ocultos(&mut self) {
        let Some(g) = &mut self.ocultos else { return };
        let n = g.novedades();
        self.novedades.cambios.extend(n.cambios);
        self.novedades.terminadas.extend(n.terminadas);
        self.novedades.ofrecidos.extend(n.ofrecidos);
    }

    /// El grupo de los NVMe escondidos, si la unidad es suya.
    fn oculto(&mut self, id: IdUnidad) -> Option<&mut Grupo> {
        self.ocultos.as_mut().filter(|_| Grupo::es_suya(id))
    }

    /// Pone al día si la unidad trabaja, y avisa si cambió.
    fn revisar_estado(&mut self, id: IdUnidad) {
        let Some(caida) = self.puerto(id).map(|p| p.caido) else { return };
        let Some(u) = self.unidades.iter_mut().find(|u| u.id == id) else { return };
        if u.info.esta(estado::CAIDA) != caida {
            u.info.estado ^= estado::CAIDA;
            self.novedades.cambios.push(CambioUnidad::Cambio { id, info: Box::new(u.info.clone()) });
        }
    }

    fn hacer(&mut self, orden: &Orden) -> Result<Respuesta, FalloOrden> {
        if self.ausente {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, "el controlador ya no responde"));
        }
        let ausente = || FalloOrden::nuevo(ClaseFallo::Ausente, format!("la unidad {} ya no está", orden.unidad));
        let p = self.controlador.puertos.iter_mut().find(|p| p.unidad == orden.unidad).ok_or_else(ausente)?;
        let u = self.unidades.iter_mut().find(|u| u.id == orden.unidad).ok_or_else(ausente)?;
        let tramos: Vec<Tramo> = match &orden.datos {
            Datos::Ninguno => Vec::new(),
            Datos::Dma(t) => t.iter().map(|t| Tramo { bus: t.bus, largo: t.largo as u64 }).collect(),
            Datos::Bytes(_) => return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "este controlador quiere los datos en memoria de DMA")),
        };
        if let Some(s) = &mut u.scsi {
            return hacer_paquete(p, s, orden, &tramos);
        }
        if !p.usable() {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, format!("{}: no hay un disco en condiciones", p.nombre())));
        }
        let largo = orden.datos.largo() as u64;
        match &orden.que {
            Que::Leer { lba, sectores } => {
                p.transferir(false, *lba, u64::from(*sectores), &tramos, false)?;
                Ok(Respuesta::Movidos(largo))
            }
            Que::Escribir { lba, sectores, fua } => {
                p.transferir(true, *lba, u64::from(*sectores), &tramos, *fua)?;
                Ok(Respuesta::Movidos(largo))
            }
            Que::Vaciar => {
                p.vaciar()?;
                Ok(Respuesta::Nada)
            }
            Que::Descartar(rangos) => p.descartar(rangos).map(|()| Respuesta::Nada),
            Que::Salud => p.salud().map(|s| Respuesta::Salud(Box::new(s))),
            Que::Cruda(Cruda::Ata { registros, sentido, extendida, .. }) => {
                let escribir = *sentido == Sentido::AlAparato;
                let quedo = p.cruda(registros, *extendida, escribir, &tramos, largo, orden.plazo_ms)?;
                Ok(Respuesta::Cruda { respuesta: RespuestaCruda::Ata(quedo), movidos: largo })
            }
            Que::Ceros { .. } | Que::Cruda(_) | Que::Medio(_) => Err(FalloOrden::no_soportado(orden.que.nombre())),
        }
    }

    /// Pregunta por el medio de las ópticas que hace rato no se miran.
    fn revisar_medios(&mut self) {
        for u in &mut self.unidades {
            let Some(s) = &mut u.scsi else { continue };
            if u.ultimo_medio.transcurrido() < ESPERA_MEDIO || !matches!(s.info.tipo, TipoUnidad::Optica | TipoUnidad::Disco) {
                continue;
            }
            u.ultimo_medio = Instante::ahora();
            let Some(p) = self.controlador.puertos.iter_mut().find(|p| p.unidad == u.id && !p.caido) else { continue };
            match s.medio_cambio(p) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(f) => {
                    p.anotar_externo(format!("preguntando por el medio: {}", f));
                    continue;
                }
            }
            match s.revisar_medio(p) {
                Ok(true) => {
                    let caida = u.info.estado & estado::CAIDA;
                    u.info = s.info.clone();
                    u.info.estado |= caida;
                    self.novedades.cambios.push(CambioUnidad::Cambio { id: u.id, info: Box::new(u.info.clone()) });
                }
                Ok(false) => {}
                Err(f) => p.anotar_externo(format!("no se pudo reconocer el medio: {}", f)),
            }
        }
    }

    fn vigilar(&mut self) {
        for s in self.controlador.vigilar() {
            match s {
                Suceso::Cayo(id) | Suceso::Volvio(id) => self.revisar_estado(id),
                Suceso::SeFue(id, motivo) => {
                    self.unidades.retain(|u| u.id != id);
                    self.novedades.cambios.push(CambioUnidad::Retirada { id, motivo });
                }
            }
        }
        self.anunciar();
    }
}

/// Lo que se sabe de un puerto, sin preguntarle nada.
fn info_de(p: &PuertoSata) -> InfoUnidad {
    let lugar = Lugar { puerto: p.numero, objetivo: p.pmp.map_or(0, u32::from), unidad: 0 };
    let mut i = InfoUnidad {
        transporte: Transporte::Sata,
        lugar,
        velocidad: p.velocidad(),
        tamano_sector: 512,
        tamano_fisico: 512,
        limites: Limites { sectores: 65536, tramos: 8192, bytes_tramo: 1 << 30, alineacion: 512, frontera: 0, sin_huecos: 0, profundidad: 1 },
        identificacion: p.crudo().to_vec(),
        ..InfoUnidad::default()
    };
    if p.caido {
        i.estado |= estado::CAIDA;
    }
    if p.enchufable() {
        i.sabe |= sabe::ENCHUFABLE;
    }
    if p.tipo == tipo_disco::ATAPI {
        i.tipo = TipoUnidad::Optica;
        // De a dos bytes, y en una sola orden: lo que quepa en su PRDT.
        i.limites = Limites { sectores: SECTORES_OPTICA, tramos: MAX_PRD as u32, alineacion: 2, bytes_tramo: 4 << 20, ..i.limites };
        if let Some(a) = p.atapi() {
            i.tipo = match a.tipo {
                0 => TipoUnidad::Disco,
                1 => TipoUnidad::Cinta,
                5 => TipoUnidad::Optica,
                otro => TipoUnidad::Otra(otro),
            };
            (i.modelo, i.serie, i.firmware) = (a.modelo.clone(), a.serie.clone(), a.firmware.clone());
        }
        return i;
    }
    if p.tipo != tipo_disco::ATA {
        i.tipo = TipoUnidad::Otra(TIPO_DESCONOCIDO);
        return i;
    }
    let Some(id) = p.identificacion() else { return i };
    let d = p.detalle_id();
    (i.modelo, i.serie, i.firmware) = (id.modelo.clone(), id.serie.clone(), id.firmware.clone());
    i.identificador = d.wwn;
    i.sectores = id.sectores;
    i.tamano_sector = id.tamano_logico;
    i.tamano_fisico = id.tamano_fisico;
    i.alineacion = id.alineacion;
    i.rotacion = id.rotacion;
    if i.velocidad == 0 {
        i.velocidad = id.velocidad;
    }
    let cola = p.cola();
    i.cola = cola as u32;
    let (sectores, rangos) = p.limites_descarte();
    if rangos != 0 {
        i.descarte = LimitesDescarte { rangos, sectores, granularidad: id.tamano_fisico / id.tamano_logico.max(1), alineacion: 0, ceros: 0 };
    }
    let marcas = [
        (true, sabe::VACIAR | sabe::CRUDA_ATA),
        (cola > 1, sabe::COLA),
        ((cola > 1 || d.fua && id.lba48) && !p.rareza.sin_fua, sabe::FUA),
        (d.smart, sabe::SALUD),
        (d.removible, sabe::REMOVIBLE),
        (rangos != 0, sabe::DESCARTAR),
        (rangos != 0 && id.recorte_determinado && id.recorte_da_ceros, sabe::DESCARTE_EN_CEROS),
    ];
    i.sabe |= marcas.iter().filter(|m| m.0).fold(0, |n, m| n | m.1);
    let estados = [
        (id.cache_escritura, estado::CACHE_ESCRITURA),
        (id.cache_lectura, estado::CACHE_LECTURA),
        (id.seguridad & 1 << 2 != 0, estado::BLOQUEADA),
    ];
    i.estado |= estados.iter().filter(|m| m.0).fold(0, |n, m| n | m.1);
    i
}

/// Una orden a una unidad ATAPI, con los reintentos que diga su sentido.
fn hacer_paquete(p: &mut PuertoSata, s: &UnidadScsi, orden: &Orden, tramos: &[Tramo]) -> Result<Respuesta, FalloOrden> {
    if matches!(orden.que, Que::Salud) {
        return s.salud(p).map(|s| Respuesta::Salud(Box::new(s)));
    }
    let Some(c) = s.traducir(&orden.que)? else { return Ok(Respuesta::Nada) };
    let plazo = if orden.plazo_ms != 0 { orden.plazo_ms } else { c.plazo_ms };
    let escribir = c.direccion == Sentido::AlAparato;
    let largo = if c.parametros.is_empty() { orden.datos.largo() } else { c.parametros.len() };
    let mut intento = 0;
    loop {
        let r = if c.parametros.is_empty() {
            p.paquete_en(&c.cdb, tramos, largo as u64, escribir, plazo)?
        } else {
            scsi::Ejecutor::ejecutar(p, &c.cdb, scsi::Traslado::Escribir(&c.parametros), plazo)?
        };
        match s.interpretar(&orden.que, &r, u32::try_from(largo).unwrap_or(u32::MAX), intento) {
            Accion::Terminar(fin) => return fin,
            Accion::Reintentar { tras_ms } => espera::pausa_ms(u64::from(tras_ms)),
            Accion::Arrancar => {
                scsi::Ejecutor::ejecutar(p, &scsi::cdb::arrancar(true, false), scsi::Traslado::Ninguno, scsi::unidad::PLAZO_LARGO_MS)?;
            }
        }
        intento += 1;
    }
}

impl Comun for Ahci {
    fn describir(&self) -> String {
        match &self.ocultos {
            Some(g) => format!("{}\n{}", self.controlador.descripcion, g.describir()),
            None => self.controlador.descripcion.clone(),
        }
    }

    fn diario(&self) -> Vec<String> {
        let mut notas = self.controlador.notas.clone();
        notas.extend(self.ocultos.iter().flat_map(|g| g.diario()));
        notas
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    /// Lleva al medio la caché de cada disco escrito desde su último vaciado,
    /// porque dormir puede cortarle la corriente. No hay órdenes a medias: se
    /// hacen de a una.
    fn suspender(&mut self) -> Vec<String> {
        self.suspendido = true;
        let mut hecho = Vec::new();
        for p in self.controlador.puertos.iter_mut().filter(|p| p.usable() && p.sucio) {
            let texto = match p.vaciar() {
                Ok(()) => String::from("antes de dormir: caché de escritura llevada al medio (FLUSH CACHE EXT)"),
                Err(f) => {
                    eprintln!("disco: {}: no se pudo vaciar la caché antes de dormir: {}", p.nombre(), f);
                    format!("antes de dormir: el vaciado de la caché falló: {}", f)
                }
            };
            p.anotar_externo(texto.clone());
            hecho.push(format!("{}: {}", p.nombre(), texto));
        }
        if let Some(g) = &mut self.ocultos {
            hecho.extend(g.suspender());
        }
        self.recoger_ocultos();
        hecho
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        let r = match self.controlador.reanudar() {
            Ok(r) => r,
            Err(f) => {
                self.ausente = !self.controlador.responde();
                return Err(fallo(f));
            }
        };
        let resumen = if r.retomado { "reanudado: volvió a tomar el controlador" } else { "reanudado: conserva su configuración" };
        for n in &r.notas {
            self.controlador.notas.push(format!("al reanudar: {}", n));
        }
        for p in &mut self.controlador.puertos {
            p.anotar_externo(String::from(resumen));
        }
        let ids: Vec<IdUnidad> = self.unidades.iter().map(|u| u.id).collect();
        for id in ids {
            self.revisar_estado(id);
        }
        let mut notas = r.notas;
        notas.extend(r.fallos.iter().map(|f| format!("un puerto no volvió: {}", f)));
        let mut total = Reanudacion { retomado: r.retomado, perdidas: 0, notas };
        if let Some(g) = &mut self.ocultos {
            let de_ellos = g.reanudar()?;
            total.retomado &= de_ellos.retomado;
            total.perdidas = de_ellos.perdidas;
            total.notas.extend(de_ellos.notas);
        }
        self.recoger_ocultos();
        Ok(total)
    }
}

impl ControladorAlmacenamiento for Ahci {
    fn dma(&self) -> Option<Dma> {
        Some(self.dma.clone())
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        if let Some(g) = self.oculto(orden.unidad) {
            let r = g.encolar(orden);
            self.recoger_ocultos();
            return r;
        }
        let resultado = self.hacer(&orden);
        self.revisar_estado(orden.unidad);
        self.novedades.terminadas.push(Terminada { id: orden.id, resultado, datos: orden.datos });
        Ok(())
    }

    fn empujar(&mut self) {
        if let Some(g) = &mut self.ocultos {
            g.empujar();
        }
    }

    /// Nadie pide avisos en el puerto: las órdenes se esperan donde se mandan.
    fn atender(&mut self, _numero: u32, _paquete: &Paquete) {}

    fn revisar(&mut self) {
        if self.suspendido || self.ausente {
            return;
        }
        if !self.controlador.responde() {
            self.ausente = true;
            return;
        }
        self.vigilar();
        self.revisar_medios();
        if let Some(g) = &mut self.ocultos {
            g.revisar();
        }
        self.recoger_ocultos();
    }

    fn espera_ms(&self) -> u32 {
        let de_aqui = if self.controlador.en_transito() { 100 } else { 1000 };
        self.ocultos.as_ref().map_or(de_aqui, |g| g.espera_ms().min(de_aqui))
    }

    fn novedades(&mut self) -> Novedades {
        core::mem::take(&mut self.novedades)
    }

    /// Dormir solo vacía las cachés: los puertos quedan como estaban. Un NVMe, no.
    fn atiende_suspendido(&self) -> bool {
        self.ocultos.is_none()
    }

    fn cancelar(&mut self, id: u64) -> Result<(), Fallo> {
        // Las de los puertos terminan dentro de `encolar`.
        let r = self.ocultos.as_mut().map_or_else(|| Err(Fallo::no_soportado("cancelar una orden")), |g| g.cancelar(id));
        self.recoger_ocultos();
        r
    }

    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        if let Some(g) = self.oculto(id) {
            let r = g.reiniciar_unidad(id);
            self.recoger_ocultos();
            return r;
        }
        let p = self.puerto(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        let fin = p.reiniciar().map_err(fallo);
        self.revisar_estado(id);
        fin
    }

    fn ahorrar(&mut self, id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        if let Some(g) = self.oculto(id) {
            let r = g.ahorrar(id, cuanto);
            self.recoger_ocultos();
            return r;
        }
        let p = self.puerto(id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        if !p.usable() {
            return Err(Fallo::no_soportado("el ahorro de energía de una unidad que no es un disco ATA"));
        }
        p.ahorrar(cuanto).map_err(|f| {
            let causa = if f.clase == ClaseFallo::NoSoportado { Causa::NoSoportado } else { Causa::Rechazado };
            Fallo::nuevo(causa, f.texto)
        })
    }

    fn buscar(&mut self) -> Result<(), Fallo> {
        self.revisar();
        let r = self.ocultos.as_mut().map_or(Ok(()), |g| g.buscar());
        self.recoger_ocultos();
        r
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        if let Some(g) = self.ocultos.as_ref().filter(|_| Grupo::es_suya(id)) {
            return g.contadores(id);
        }
        self.controlador.puertos.iter().find(|p| p.unidad == id).map_or_else(Contadores::default, |p| Contadores {
            ordenes: p.comandos,
            errores: p.errores,
            recuperaciones: p.recuperaciones,
            sectores_leidos: p.sectores_leidos,
            sectores_escritos: p.sectores_escritos,
            ..Contadores::default()
        })
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        if let Some(g) = self.ocultos.as_ref().filter(|_| Grupo::es_suya(id)) {
            return g.registro(id);
        }
        self.controlador.puertos.iter().find(|p| p.unidad == id).map(|p| p.registro.clone()).unwrap_or_default()
    }
}
