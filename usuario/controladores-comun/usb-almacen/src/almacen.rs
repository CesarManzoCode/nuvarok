//! El `ControladorAlmacenamiento` sobre un `Transporte`: cada unidad lógica es
//! una unidad. Con un transporte de a una, la orden se hace dentro de
//! `encolar`; con cola, se lanza y se recoge en `atender` y `revisar`.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::usb::Velocidad;
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, Cruda, Datos, FalloOrden, IdUnidad, InfoUnidad, Limites,
    Lugar, Novedades, Orden, Que, Reanudacion, Respuesta, RespuestaCruda, Sentido as Direccion, Terminada, TipoUnidad, Transporte as Via,
    estado as en, sabe,
};
use controlador::modulo::Diario;
use controlador::pci::Dma;
use controlador::{Fallo, espera};
use scsi::sentido::{Sentido, clave};
use scsi::{Accion, Comando, Ejecutor, Resultado, Traslado, UnidadScsi, cdb, estado};

use crate::puentes::{self, Ata, Puente};
use crate::{Rarezas, Transporte};

const ESPERA_MEDIO: Duracion = Duracion::desde_s(2);
/// Bytes de datos de una orden del servicio.
const MAX_BYTES: u32 = 128 * 1024;
/// Veces que se repite una orden que se perdió en el bus.
const REINTENTOS_ENLACE: u32 = 2;
const MAX_REGISTRO: usize = 64;

struct Unidad {
    id: IdUnidad,
    lun: u8,
    scsi: UnidadScsi,
    puente: Puente,
    medio: Instante,
    cuentas: Contadores,
    registro: Vec<String>,
}

/// Una orden en vuelo (solo con cola).
struct EnCurso {
    orden: Orden,
    comando: Comando,
    lun: u8,
    intento: u32,
    enlaces: u32,
}

struct Lun<'a, T: Transporte> {
    t: &'a mut T,
    lun: u8,
}

impl<T: Transporte> Ejecutor for Lun<'_, T> {
    fn ejecutar(&mut self, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        self.t.ejecutar(self.lun, cdb, datos, plazo_ms)
    }
}

pub struct Almacen<T: Transporte> {
    t: T,
    nombre: String,
    rarezas: Rarezas,
    unidades: Vec<Unidad>,
    novedades: Novedades,
    diario: Diario,
    curso: BTreeMap<u64, EnCurso>,
    /// Las que esperan lugar o su pausa antes de repetirse.
    espera: VecDeque<(Instante, u64)>,
    ficha: u64,
    suspendido: bool,
    ausente: bool,
}

/// La velocidad del enlace en Mbit/s.
fn mbits(v: Velocidad) -> u32 {
    match v {
        Velocidad::Baja => 1,
        Velocidad::Completa => 12,
        Velocidad::Alta => 480,
        Velocidad::Super => 5000,
        Velocidad::SuperPlus => 10000,
    }
}

impl<T: Transporte> Almacen<T> {
    /// Reconoce las unidades. Con `vacio` no mira ninguna (un aparato al que
    /// solo se le cambió el modo).
    pub fn nuevo(t: T, nombre: String, rarezas: Rarezas, diario: Diario, vacio: bool) -> Result<Almacen<T>, Fallo> {
        let mut a = Almacen {
            t,
            nombre,
            rarezas,
            unidades: Vec::new(),
            novedades: Novedades::default(),
            diario,
            curso: BTreeMap::new(),
            espera: VecDeque::new(),
            ficha: 0,
            suspendido: false,
            ausente: false,
        };
        if vacio {
            return Ok(a);
        }
        let luns = a.t.unidades();
        let mut primer_fallo = None;
        for lun in &luns {
            if let Err(f) = a.reconocer(*lun) {
                a.diario.avisar(format!("la unidad lógica {} no se pudo reconocer: {}", lun, f));
                primer_fallo.get_or_insert(f);
            }
        }
        a.juntar_notas();
        match primer_fallo {
            Some(f) if a.unidades.is_empty() => Err(Fallo::protocolo(format!("ninguna unidad respondió: {}", f))),
            _ => Ok(a),
        }
    }

    fn reconocer(&mut self, lun: u8) -> Result<(), FalloOrden> {
        let (vid, pid) = (self.t.aparato().fabricante(), self.t.aparato().producto());
        let conocido = puentes::conocido(vid, pid);
        let (fabricante, modelo, serie) = self.t.aparato().textos();
        let base = InfoUnidad {
            transporte: Via::Usb,
            lugar: Lugar { puerto: 0, objetivo: 0, unidad: u64::from(lun) },
            serie,
            velocidad: mbits(self.t.aparato().velocidad()),
            limites: Limites { sectores: MAX_BYTES / 512, profundidad: self.t.profundidad(), ..Limites::default() },
            sabe: sabe::ENCHUFABLE,
            ..InfoUnidad::default()
        };
        let mut rarezas = self.rarezas.scsi();
        rarezas.ata = !self.rarezas.sin_ata && matches!(conocido, Some(p) if p != Puente::SinAta);
        rarezas.sin_ata |= conocido == Some(Puente::SinAta);
        let mut ej = Lun { t: &mut self.t, lun };
        let Some(mut s) = UnidadScsi::descubrir(&mut ej, base, rarezas, 2000)? else { return Ok(()) };
        // El servicio pide en sectores de la unidad: que no pase de `MAX_BYTES`.
        let sector = s.info.tamano_sector.max(512);
        s.info.limites.sectores = s.info.limites.sectores.min(MAX_BYTES / sector).max(1);
        if self.rarezas.sin_fua {
            s.info.sabe &= !sabe::FUA;
        }
        if self.t.profundidad() > 1 {
            s.info.sabe |= sabe::COLA;
        }
        s.info.notas.push(format!("USB {:04x}:{:04x} {} {} por {}", vid, pid, fabricante, modelo, self.t.nombre()));
        let id = lun as IdUnidad + 1;
        self.novedades.cambios.push(CambioUnidad::Nueva { id, info: Box::new(s.info.clone()) });
        self.unidades.push(Unidad {
            id,
            lun,
            scsi: s,
            puente: conocido.unwrap_or_default(),
            medio: Instante::ahora(),
            cuentas: Contadores::default(),
            registro: Vec::new(),
        });
        Ok(())
    }

    fn juntar_notas(&mut self) {
        for n in self.t.notas() {
            self.diario.anotar(n);
        }
    }

    fn unidad(&mut self, id: IdUnidad) -> Option<&mut Unidad> {
        self.unidades.iter_mut().find(|u| u.id == id)
    }

    fn terminar(&mut self, orden: Orden, resultado: Result<Respuesta, FalloOrden>) {
        if let Some(u) = self.unidades.iter_mut().find(|u| u.id == orden.unidad) {
            u.cuentas.ordenes = u.cuentas.ordenes.saturating_add(1);
            match &resultado {
                Ok(_) => {
                    let n = |s: u32| u64::from(s);
                    match orden.que {
                        Que::Leer { sectores, .. } => u.cuentas.sectores_leidos = u.cuentas.sectores_leidos.saturating_add(n(sectores)),
                        Que::Escribir { sectores, .. } => u.cuentas.sectores_escritos = u.cuentas.sectores_escritos.saturating_add(n(sectores)),
                        _ => {}
                    }
                }
                Err(f) => {
                    u.cuentas.errores = u.cuentas.errores.saturating_add(1);
                    if u.registro.len() >= MAX_REGISTRO {
                        u.registro.remove(0);
                    }
                    u.registro.push(format!("{}: {}", orden.que.nombre(), f));
                    // El medio pudo cambiar: se mira en la próxima vuelta.
                    if matches!(f.clase, ClaseFallo::MedioCambiado | ClaseFallo::SinMedio) {
                        u.medio = Instante::ahora().saturating_sub_duracion(ESPERA_MEDIO);
                    }
                }
            }
        }
        self.novedades.terminadas.push(Terminada { id: orden.id, resultado, datos: orden.datos });
    }

    /// Una orden entera, esperándola.
    fn hacer(&mut self, orden: &mut Orden) -> Result<Respuesta, FalloOrden> {
        let i = self.unidades.iter().position(|u| u.id == orden.unidad);
        let Some(u) = i.and_then(|i| self.unidades.get_mut(i)) else {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, format!("la unidad {} ya no está", orden.unidad)));
        };
        let lun = u.lun;
        match &orden.que {
            Que::Salud => {
                let disco_ata = u.scsi.info.sabe(sabe::CRUDA_ATA) || u.puente.propio();
                if disco_ata && u.scsi.info.tipo == TipoUnidad::Disco && !self.rarezas.sin_ata && u.puente != Puente::SinAta {
                    match u.puente.salud(&mut self.t, lun) {
                        Ok(s) => return Ok(Respuesta::Salud(Box::new(s))),
                        Err(f) => u.registro.push(format!("SMART por {}: {}", u.puente.nombre(), f)),
                    }
                }
                let mut ej = Lun { t: &mut self.t, lun };
                return u.scsi.salud(&mut ej).map(|s| Respuesta::Salud(Box::new(s)));
            }
            Que::Cruda(Cruda::Ata { registros, protocolo, sentido, extendida }) if u.puente.propio() => {
                let a = Ata { registros: *registros, protocolo: *protocolo, sentido: *sentido, extendida: *extendida };
                let largo = orden.datos.largo();
                let traslado = match (&mut orden.datos, a.sentido) {
                    (Datos::Bytes(b), Direccion::DelAparato) => Traslado::Leer(b),
                    (Datos::Bytes(b), Direccion::AlAparato) => Traslado::Escribir(b),
                    _ => Traslado::Ninguno,
                };
                let fin = u.puente.orden(&mut self.t, lun, &a, traslado)?;
                let movidos = largo.saturating_sub(fin.resto as usize) as u64;
                let respuesta = match fin.registros {
                    Some(r) => RespuestaCruda::Ata(r),
                    // El puente no devuelve registros: no se inventan.
                    None => RespuestaCruda::Scsi { estado: estado::BIEN, sentido: Vec::new(), resto: fin.resto },
                };
                return Ok(Respuesta::Cruda { respuesta, movidos });
            }
            _ => {}
        }
        let Some(c) = u.scsi.traducir(&orden.que)? else { return Ok(Respuesta::Nada) };
        let plazo = if orden.plazo_ms != 0 { orden.plazo_ms } else { c.plazo_ms };
        let mut parametros = c.parametros.clone();
        let mut intento = 0;
        loop {
            let traslado = if !parametros.is_empty() {
                Traslado::Escribir(&parametros)
            } else {
                match (&mut orden.datos, c.direccion) {
                    (Datos::Bytes(b), Direccion::DelAparato) => Traslado::Leer(b),
                    (Datos::Bytes(b), Direccion::AlAparato) => Traslado::Escribir(b),
                    (Datos::Dma(_), _) => return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "USB quiere los datos en bytes, no en memoria de DMA")),
                    _ => Traslado::Ninguno,
                }
            };
            let largo = match &traslado {
                Traslado::Ninguno => 0,
                Traslado::Leer(b) => b.len(),
                Traslado::Escribir(b) => b.len(),
            };
            let accion = match self.t.ejecutar(lun, &c.cdb, traslado, plazo) {
                Ok(r) => u.scsi.interpretar(&orden.que, &r, u32::try_from(largo).unwrap_or(u32::MAX), intento),
                Err(f) if f.clase == ClaseFallo::Enlace && intento < REINTENTOS_ENLACE => Accion::Reintentar { tras_ms: 10 },
                Err(f) => Accion::Terminar(Err(f)),
            };
            match accion {
                Accion::Terminar(fin) => {
                    parametros.clear();
                    return fin;
                }
                Accion::Reintentar { tras_ms } => espera::pausa_ms(u64::from(tras_ms)),
                Accion::Arrancar => {
                    self.t.ejecutar(lun, &cdb::arrancar(true, false), Traslado::Ninguno, scsi::unidad::PLAZO_LARGO_MS)?;
                }
            }
            u.cuentas.reintentos = u.cuentas.reintentos.saturating_add(1);
            intento += 1;
        }
    }

    /// Si la orden puede ir en la cola; si no, va por `hacer`.
    fn para_la_cola(&self, orden: &Orden) -> Option<(u8, Comando)> {
        if self.t.profundidad() <= 1 || matches!(orden.datos, Datos::Dma(_)) {
            return None;
        }
        if !matches!(orden.que, Que::Leer { .. } | Que::Escribir { .. } | Que::Vaciar) {
            return None;
        }
        let u = self.unidades.iter().find(|u| u.id == orden.unidad)?;
        let c = u.scsi.traducir(&orden.que).ok()??;
        Some((u.lun, c))
    }

    /// Lanza la orden `ficha` de `curso`; si no hay lugar, queda en espera.
    fn lanzar(&mut self, ficha: u64) {
        let Some(e) = self.curso.get_mut(&ficha) else { return };
        // Los datos viajan con la orden hasta que vuelve.
        let datos = match (&mut e.orden.datos, e.comando.direccion) {
            (Datos::Bytes(b), Direccion::DelAparato | Direccion::AlAparato) => core::mem::take(b),
            _ => Vec::new(),
        };
        let plazo = if e.orden.plazo_ms != 0 { e.orden.plazo_ms } else { e.comando.plazo_ms };
        if let Err(devueltos) = self.t.lanzar(ficha, e.lun, &e.comando.cdb, datos, e.comando.direccion, plazo) {
            if let Datos::Bytes(b) = &mut e.orden.datos
                && !devueltos.is_empty()
            {
                *b = devueltos;
            }
            self.espera.push_back((Instante::ahora(), ficha));
        }
    }

    fn recoger(&mut self) {
        self.t.progresar();
        for h in self.t.hechas() {
            let Some(mut e) = self.curso.remove(&h.ficha) else { continue };
            let largo = match &mut e.orden.datos {
                Datos::Bytes(b) if e.comando.direccion != Direccion::Ninguno => {
                    *b = h.datos;
                    b.len()
                }
                _ => 0,
            };
            let accion = match (h.resultado, self.unidades.iter().find(|u| u.id == e.orden.unidad)) {
                (Ok(r), Some(u)) => u.scsi.interpretar(&e.orden.que, &r, u32::try_from(largo).unwrap_or(u32::MAX), e.intento),
                (Err(f), Some(_)) if f.clase == ClaseFallo::Enlace && e.enlaces < REINTENTOS_ENLACE => {
                    e.enlaces += 1;
                    Accion::Reintentar { tras_ms: 10 }
                }
                (Err(f), _) => Accion::Terminar(Err(f)),
                (Ok(_), None) => Accion::Terminar(Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está"))),
            };
            let pausa = match accion {
                Accion::Terminar(fin) => {
                    self.terminar(e.orden, fin);
                    continue;
                }
                Accion::Reintentar { tras_ms } => tras_ms,
                Accion::Arrancar => {
                    if let Err(f) = self.t.ejecutar(e.lun, &cdb::arrancar(true, false), Traslado::Ninguno, scsi::unidad::PLAZO_LARGO_MS) {
                        self.terminar(e.orden, Err(f));
                        continue;
                    }
                    0
                }
            };
            e.intento += 1;
            self.espera.push_back((Instante::ahora() + Duracion::desde_ms(u64::from(pausa)), h.ficha));
            self.curso.insert(h.ficha, e);
        }
        // Las que esperaban y ya pueden salir; una vuelta, sin girar.
        for _ in 0..self.espera.len() {
            let Some((cuando, ficha)) = self.espera.pop_front() else { break };
            if cuando <= Instante::ahora() {
                self.lanzar(ficha);
            } else {
                self.espera.push_back((cuando, ficha));
            }
        }
        self.juntar_notas();
    }

    /// Termina todo y retira las unidades: el aparato se fue.
    fn retirar(&mut self) {
        self.ausente = true;
        let fichas: Vec<u64> = self.curso.keys().copied().collect();
        for f in fichas {
            if let Some(e) = self.curso.remove(&f) {
                self.terminar(e.orden, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "se desenchufó el aparato")));
            }
        }
        self.espera.clear();
        for u in self.unidades.drain(..) {
            self.novedades.cambios.push(CambioUnidad::Retirada { id: u.id, motivo: String::from("se desenchufó el aparato USB") });
        }
    }

    /// Pregunta por el medio de las unidades removibles.
    fn revisar_medios(&mut self) {
        for u in &mut self.unidades {
            if !u.scsi.info.sabe(sabe::REMOVIBLE) || u.medio.transcurrido() < ESPERA_MEDIO {
                continue;
            }
            u.medio = Instante::ahora();
            let mut ej = Lun { t: &mut self.t, lun: u.lun };
            let cambio = ej.ejecutar(&cdb::prueba_lista(), Traslado::Ninguno, scsi::unidad::PLAZO_CORTO_MS).map(|r| {
                if r.estado == estado::BIEN {
                    return u.scsi.info.sectores == 0;
                }
                let sin_medio = scsi::unidad::fallo_de("TEST UNIT READY", &r).clase == ClaseFallo::SinMedio;
                let atencion = Sentido::leer(&r.sentido).is_some_and(|s| s.clave == clave::ATENCION);
                atencion || (sin_medio && !u.scsi.info.esta(en::SIN_MEDIO))
            });
            match cambio.and_then(|c| if c { u.scsi.revisar_medio(&mut ej) } else { Ok(false) }) {
                Ok(true) => self.novedades.cambios.push(CambioUnidad::Cambio { id: u.id, info: Box::new(u.scsi.info.clone()) }),
                Ok(false) => {}
                Err(f) => u.registro.push(format!("preguntando por el medio: {}", f)),
            }
        }
    }
}

impl<T: Transporte> Comun for Almacen<T> {
    fn describir(&self) -> String {
        let mut t = format!("{}: almacenamiento USB; {}", self.nombre, self.t.describir());
        for u in &self.unidades {
            t += &format!(
                "\nunidad {}: {} {} ({} sectores de {} bytes), órdenes ATA: {}",
                u.lun,
                u.scsi.info.fabricante,
                u.scsi.info.modelo,
                u.scsi.info.sectores,
                u.scsi.info.tamano_sector,
                u.puente.nombre()
            );
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        // Lo que está en vuelo se espera antes de vaciar.
        let hasta = Instante::ahora() + Duracion::desde_s(30);
        while !self.curso.is_empty() && Instante::ahora() < hasta && !self.t.aparato().ausente() {
            self.recoger();
            espera::pausa_ms(2);
        }
        for u in &self.unidades {
            if u.scsi.info.sabe(sabe::VACIAR) && u.cuentas.sectores_escritos != 0 {
                let r = self.t.ejecutar(u.lun, &cdb::vaciar(), Traslado::Ninguno, scsi::unidad::PLAZO_LARGO_MS);
                hecho.push(match r {
                    Ok(r) if r.estado == estado::BIEN => format!("unidad {}: caché llevada al medio", u.lun),
                    Ok(r) => format!("unidad {}: {}", u.lun, scsi::unidad::fallo_de("vaciando la caché", &r)),
                    Err(f) => format!("unidad {}: no se pudo vaciar la caché: {}", u.lun, f),
                });
            }
        }
        hecho.extend(self.t.suspender());
        self.recoger();
        self.suspendido = true;
        hecho
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let notas = match self.t.reanudar() {
            Ok(n) => n,
            Err(f) => {
                if self.t.aparato().ausente() {
                    self.retirar();
                }
                return Err(f);
            }
        };
        self.suspendido = false;
        for u in &mut self.unidades {
            u.medio = Instante::ahora().saturating_sub_duracion(ESPERA_MEDIO);
        }
        Ok(Reanudacion { retomado: false, perdidas: 0, notas })
    }
}

impl<T: Transporte> ControladorAlmacenamiento for Almacen<T> {
    fn dma(&self) -> Option<Dma> {
        None
    }

    fn encolar(&mut self, mut orden: Orden) -> Result<(), Orden> {
        if self.ausente || self.t.aparato().ausente() {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "se desenchufó el aparato")));
            return Ok(());
        }
        if self.suspendido {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Suspendido, "el controlador está suspendido")));
            return Ok(());
        }
        if let Some((lun, comando)) = self.para_la_cola(&orden) {
            if self.curso.len() >= self.t.profundidad() as usize {
                return Err(orden);
            }
            self.ficha = self.ficha.wrapping_add(1);
            let ficha = self.ficha;
            self.curso.insert(ficha, EnCurso { orden, comando, lun, intento: 0, enlaces: 0 });
            self.lanzar(ficha);
            return Ok(());
        }
        let resultado = self.hacer(&mut orden);
        self.terminar(orden, resultado);
        self.juntar_notas();
        Ok(())
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) {
        self.recoger();
    }

    fn revisar(&mut self) {
        if self.ausente {
            return;
        }
        if self.t.aparato().ausente() {
            self.retirar();
            return;
        }
        if self.suspendido {
            return;
        }
        self.recoger();
        if self.curso.is_empty() {
            self.revisar_medios();
        }
    }

    fn espera_ms(&self) -> u32 {
        if !self.espera.is_empty() {
            10
        } else if !self.curso.is_empty() {
            200
        } else {
            1000
        }
    }

    fn novedades(&mut self) -> Novedades {
        core::mem::take(&mut self.novedades)
    }

    fn cancelar(&mut self, id: u64) -> Result<(), Fallo> {
        let ficha = self.curso.iter().find(|(_, e)| e.orden.id == id).map(|(f, _)| *f);
        let Some(ficha) = ficha else {
            return Err(Fallo::no_soportado("cancelar una orden que ya no está en vuelo"));
        };
        if self.espera.iter().any(|x| x.1 == ficha) {
            self.espera.retain(|x| x.1 != ficha);
            if let Some(e) = self.curso.remove(&ficha) {
                self.terminar(e.orden, Err(FalloOrden::nuevo(ClaseFallo::Cancelada, "cancelada antes de salir")));
            }
            return Ok(());
        }
        self.t.cancelar(ficha)
    }

    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        let lun = self.unidad(id).ok_or_else(|| Fallo::ausente("la unidad"))?.lun;
        if let Some(u) = self.unidad(id) {
            u.cuentas.recuperaciones = u.cuentas.recuperaciones.saturating_add(1);
        }
        let r = self.t.reiniciar(lun);
        self.recoger();
        r
    }

    fn ahorrar(&mut self, id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        let lun = self.unidad(id).ok_or_else(|| Fallo::ausente("la unidad"))?.lun;
        match cuanto {
            Ahorro::ComoEstaba => Ok(()),
            Ahorro::DormirYa => {
                let r = self
                    .t
                    .ejecutar(lun, &cdb::arrancar(false, false), Traslado::Ninguno, scsi::unidad::PLAZO_LARGO_MS)
                    .map_err(|f| Fallo::protocolo(f.texto))?;
                if r.estado == estado::BIEN { Ok(()) } else { Err(Fallo::protocolo(scsi::unidad::fallo_de("detener la unidad", &r).texto)) }
            }
            _ => Err(Fallo::no_soportado("elegir el ahorro de energía de una unidad USB")),
        }
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        self.unidades.iter().find(|u| u.id == id).map_or_else(Contadores::default, |u| u.cuentas.clone())
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        self.unidades.iter().find(|u| u.id == id).map(|u| u.registro.clone()).unwrap_or_default()
    }
}
