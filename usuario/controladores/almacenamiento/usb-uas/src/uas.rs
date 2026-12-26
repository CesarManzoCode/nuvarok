//! El transporte UAS: cuatro puntos bulk (órdenes, estado, datos de entrada y de
//! salida) y unidades de información con etiqueta. En SuperSpeed cada etiqueta
//! usa su corriente; en alta velocidad el aparato avisa con READ READY o WRITE
//! READY cuándo mover los datos.
//!
//! Una orden que no termina se aborta con gestión de tareas (ABORT TASK); si no
//! alcanza, LOGICAL UNIT RESET y, si tampoco, se reinicia el puerto.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::usb::{AparatoUsb, Interfaz, TipoPunto, Transferencia, Velocidad};
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, Sentido as Direccion};
use controlador::{Avisos, Causa, Fallo, espera};
use scsi::{Resultado, Traslado};
use usb_almacen::transporte::{fallo_usb, lun_de_8};
use usb_almacen::{Hecha, Transporte};

const IU_ORDEN: u8 = 0x01;
const IU_ESTADO: u8 = 0x03;
const IU_RESPUESTA: u8 = 0x04;
const IU_TAREA: u8 = 0x05;
const IU_LEER_YA: u8 = 0x06;
const IU_ESCRIBIR_YA: u8 = 0x07;

const ABORTAR_TAREA: u8 = 0x01;
const REINICIAR_UNIDAD: u8 = 0x08;
const TAREA_HECHA: u8 = 0x00;
const TAREA_LOGRADA: u8 = 0x08;

/// Descriptor de uso de tubo. Sus identificadores: 1 órdenes, 2 estado, 3 datos
/// de entrada, 4 datos de salida.
const USO_DE_TUBO: u8 = 0x24;

/// Aviso con que el puerto despierta al servicio.
const AVISO: u32 = 1;
const LARGO_ESTADO: usize = 16 + 96;
const ETIQUETAS: u16 = 32;
const PLAZO_TAREA_MS: u64 = 5000;
/// Las órdenes que se esperan aquí no chocan con las fichas del que llama.
const INTERNA: u64 = 1 << 63;

pub struct Tubos {
    ordenes: u8,
    estado: u8,
    entrada: u8,
    salida: u8,
    /// Corrientes que admite el punto de estado.
    pub corrientes_estado: u32,
}

/// Los puntos de la alternativa UAS según su descriptor de uso de tubo, que
/// sigue a cada punto en el descriptor de configuración.
pub fn tubos(usb: &dyn AparatoUsb, i: &Interfaz) -> Result<Tubos, Fallo> {
    let configuracion = usb.descriptores().1;
    let mut resto = configuracion.as_slice();
    let (mut dentro, mut punto) = (false, 0u8);
    let mut tubos = [0u8; 5];
    while let Some(&largo) = resto.first() {
        let largo = usize::from(largo);
        if largo < 2 || largo > resto.len() {
            break;
        }
        let (d, sigue) = resto.split_at(largo);
        resto = sigue;
        match d.get(1) {
            Some(4) => dentro = d.get(2) == Some(&i.numero) && d.get(3) == Some(&i.alternativa),
            Some(5) => punto = d.get(2).copied().unwrap_or(0),
            Some(&USO_DE_TUBO) if dentro => {
                if let Some(t) = d.get(2).and_then(|id| tubos.get_mut(usize::from(*id))) {
                    *t = punto;
                }
            }
            _ => {}
        }
    }
    let [_, ordenes, estado, entrada, salida] = tubos;
    let bulk = |d: u8| i.puntos.iter().find(|p| p.direccion == d && p.tipo == TipoPunto::Bulk);
    let bien = bulk(ordenes).is_some_and(|p| !p.es_entrada())
        && bulk(estado).is_some_and(|p| p.es_entrada())
        && bulk(entrada).is_some_and(|p| p.es_entrada())
        && bulk(salida).is_some_and(|p| !p.es_entrada());
    if !bien {
        return Err(Fallo::protocolo(format!(
            "los tubos UAS no están completos (órdenes {:#04x}, estado {:#04x}, entrada {:#04x}, salida {:#04x})",
            ordenes, estado, entrada, salida
        )));
    }
    let corrientes_estado = bulk(estado).map_or(0, |p| p.corrientes);
    Ok(Tubos { ordenes, estado, entrada, salida, corrientes_estado })
}

/// Una orden en vuelo.
struct Orden {
    ficha: u64,
    lun: u8,
    sentido: Direccion,
    /// El búfer: lo que se manda, o donde queda lo leído.
    datos: Vec<u8>,
    /// Transferencia de datos encolada.
    traslado: Option<u64>,
    /// Ya no hay datos que mover.
    movidos: Option<usize>,
    /// Lo que dijo el estado.
    estado: Option<(u8, Vec<u8>)>,
    hasta: Instante,
}

pub struct Uas {
    usb: Box<dyn AparatoUsb>,
    tubos: Tubos,
    avisos: Avisos,
    /// Etiquetas para órdenes; la siguiente es la de gestión de tareas.
    etiquetas: u16,
    corrientes: bool,
    ordenes: BTreeMap<u16, Orden>,
    /// Lecturas de estado encoladas: (id, corriente).
    estados: Vec<(u64, u16)>,
    hechas: Vec<Hecha>,
    interna: u64,
    notas: Vec<String>,
    abortadas: u32,
    reinicios: u32,
}

impl Uas {
    /// La alternativa ya está puesta. Si falla devuelve el aparato, para probar
    /// con Bulk-Only.
    pub fn nuevo(mut usb: Box<dyn AparatoUsb>, i: &Interfaz, avisos: Avisos) -> Result<Uas, (Box<dyn AparatoUsb>, Fallo)> {
        let tubos = match tubos(&*usb, i) {
            Ok(t) => t,
            Err(f) => return Err((usb, f)),
        };
        let corrientes = usb.velocidad() >= Velocidad::Super;
        let mut etiquetas = ETIQUETAS;
        if corrientes {
            match usb.abrir_corrientes(&[tubos.estado, tubos.entrada, tubos.salida], ETIQUETAS + 1) {
                Ok(n) if n >= 2 => etiquetas = (n - 1).min(ETIQUETAS),
                Ok(n) => return Err((usb, Fallo::protocolo(format!("UAS necesita corrientes y hay {}", n)))),
                Err(f) => return Err((usb, f.en("abriendo las corrientes de UAS"))),
            }
        }
        Ok(Uas {
            usb,
            tubos,
            avisos,
            etiquetas,
            corrientes,
            ordenes: BTreeMap::new(),
            estados: Vec::new(),
            hechas: Vec::new(),
            interna: 0,
            notas: Vec::new(),
            abortadas: 0,
            reinicios: 0,
        })
    }

    fn pedir_estado(&mut self, etiqueta: u16) -> Result<(), Fallo> {
        let (que, corriente) = if self.corrientes {
            (Transferencia::LeerCorriente(etiqueta, LARGO_ESTADO), etiqueta)
        } else {
            (Transferencia::Leer(LARGO_ESTADO), 0)
        };
        let id = self.usb.encolar(self.tubos.estado, que, &self.avisos, AVISO)?;
        self.estados.push((id, corriente));
        Ok(())
    }

    fn pedir_datos(&mut self, etiqueta: u16) -> Result<(), Fallo> {
        let Some(o) = self.ordenes.get_mut(&etiqueta) else { return Ok(()) };
        if o.traslado.is_some() || o.movidos.is_some() {
            return Ok(());
        }
        let (punto, que) = match o.sentido {
            Direccion::DelAparato if self.corrientes => (self.tubos.entrada, Transferencia::LeerCorriente(etiqueta, o.datos.len())),
            Direccion::DelAparato => (self.tubos.entrada, Transferencia::Leer(o.datos.len())),
            // Se manda una copia: si hay que repetir, los datos siguen aquí.
            Direccion::AlAparato if self.corrientes => (self.tubos.salida, Transferencia::EscribirCorriente(etiqueta, o.datos.clone())),
            Direccion::AlAparato => (self.tubos.salida, Transferencia::Escribir(o.datos.clone(), false)),
            Direccion::Ninguno => return Ok(()),
        };
        o.traslado = Some(self.usb.encolar(punto, que, &self.avisos, AVISO)?);
        Ok(())
    }

    fn mandar_orden(&mut self, etiqueta: u16, lun: u8, cdb: &[u8]) -> Result<(), Fallo> {
        let mut iu = [0u8; 32];
        iu[0] = IU_ORDEN;
        iu[2..4].copy_from_slice(&etiqueta.to_be_bytes());
        iu[8..16].copy_from_slice(&lun_de_8(lun));
        let Some(destino) = iu.get_mut(16..16 + cdb.len()) else {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un CDB de {} bytes en UAS", cdb.len())));
        };
        destino.copy_from_slice(cdb);
        self.usb.escribir(self.tubos.ordenes, &iu, 5000)
    }

    fn etiqueta_libre(&self) -> Option<u16> {
        (1..=self.etiquetas).find(|e| !self.ordenes.contains_key(e))
    }

    /// Encola estado, datos y orden. Ante un fallo no queda nada en vuelo.
    fn emitir(&mut self, etiqueta: u16, cdb: &[u8]) -> Result<(), Fallo> {
        let Some((lun, sentido)) = self.ordenes.get(&etiqueta).map(|o| (o.lun, o.sentido)) else { return Ok(()) };
        self.pedir_estado(etiqueta)?;
        if self.corrientes && sentido != Direccion::Ninguno {
            self.pedir_datos(etiqueta)?;
        }
        self.mandar_orden(etiqueta, lun, cdb)
    }

    fn terminar(&mut self, etiqueta: u16, fallo: Option<FalloOrden>) {
        let Some(o) = self.ordenes.remove(&etiqueta) else { return };
        let resultado = match (fallo, o.estado) {
            (Some(f), _) => Err(f),
            (None, Some((estado, sentido))) => {
                let resto = u32::try_from(o.datos.len().saturating_sub(o.movidos.unwrap_or(0))).unwrap_or(u32::MAX);
                Ok(Resultado { estado, sentido, resto })
            }
            (None, None) => Err(FalloOrden::nuevo(ClaseFallo::Aparato, "UAS: la orden quedó sin estado")),
        };
        self.hechas.push(Hecha { ficha: o.ficha, resultado, datos: o.datos });
    }

    /// Cancela todo lo encolado en los puntos y falla lo que hubiera en vuelo.
    fn vaciar(&mut self, clase: ClaseFallo, por: &str) {
        for p in [self.tubos.estado, self.tubos.entrada, self.tubos.salida] {
            if let Err(f) = self.usb.cancelar(p) {
                self.notas.push(format!("cancelando el punto {:#04x}: {}", p, f));
            }
        }
        // Las canceladas se recogen igual, para soltar su lugar.
        let ids: Vec<u64> = self.estados.drain(..).map(|e| e.0).chain(self.ordenes.values_mut().filter_map(|o| o.traslado.take())).collect();
        let hasta = Instante::ahora() + Duracion::desde_ms(2000);
        for id in ids {
            while let Err(f) = self.usb.recoger(id) {
                if f.causa != Causa::Lleno || Instante::ahora() >= hasta {
                    break;
                }
                espera::pausa_us(200);
            }
        }
        let etiquetas: Vec<u16> = self.ordenes.keys().copied().collect();
        for e in etiquetas {
            self.terminar(e, Some(FalloOrden::nuevo(clase, por)));
        }
    }

    /// Gestión de tareas. Las demás órdenes siguen mientras tanto.
    fn tarea(&mut self, funcion: u8, lun: u8, de: u16) -> Result<(), Fallo> {
        let etiqueta = self.etiquetas + 1;
        let mut iu = [0u8; 16];
        iu[0] = IU_TAREA;
        iu[2..4].copy_from_slice(&etiqueta.to_be_bytes());
        iu[4] = funcion;
        iu[6..8].copy_from_slice(&de.to_be_bytes());
        iu[8..16].copy_from_slice(&lun_de_8(lun));
        self.pedir_estado(etiqueta)?;
        self.usb.escribir(self.tubos.ordenes, &iu, 5000)?;
        let hasta = Instante::ahora() + Duracion::desde_ms(PLAZO_TAREA_MS);
        loop {
            if let Some(codigo) = self.recoger_estados() {
                return match codigo {
                    TAREA_HECHA | TAREA_LOGRADA => Ok(()),
                    c => Err(Fallo::protocolo(format!("la gestión de tareas {:#04x} contestó {:#04x}", funcion, c))),
                };
            }
            if Instante::ahora() >= hasta {
                return Err(Fallo::plazo("la respuesta de gestión de tareas UAS"));
            }
            espera::pausa_us(200);
        }
    }

    /// Recoge las lecturas de estado; devuelve la respuesta de tarea si llegó.
    fn recoger_estados(&mut self) -> Option<u8> {
        let mut respuesta = None;
        let mut i = 0;
        while i < self.estados.len() {
            let (id, corriente) = self.estados[i];
            match self.usb.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => i += 1,
                Err(f) => {
                    self.estados.swap_remove(i);
                    if f.causa == Causa::Rechazado {
                        let _ = self.usb.despejar(self.tubos.estado);
                    }
                    self.notas.push(format!("leyendo el estado (corriente {}): {}", corriente, f));
                    if corriente != 0 && self.ordenes.contains_key(&corriente) {
                        self.terminar(corriente, Some(fallo_usb("UAS, leyendo el estado", f)));
                    }
                }
                Ok(t) => {
                    self.estados.swap_remove(i);
                    let largo = t.largo.min(t.datos.len());
                    if let Some(c) = self.atender_iu(&t.datos[..largo]) {
                        respuesta = Some(c);
                    }
                }
            }
        }
        respuesta
    }

    fn atender_iu(&mut self, iu: &[u8]) -> Option<u8> {
        let &[que, _, alto, bajo, ..] = iu else {
            self.notas.push(format!("una unidad de información de {} bytes", iu.len()));
            return None;
        };
        let etiqueta = u16::from_be_bytes([alto, bajo]);
        if etiqueta == self.etiquetas + 1 && que == IU_RESPUESTA {
            return iu.get(7).copied();
        }
        match que {
            IU_ESTADO => {
                let estado = iu.get(6).copied()?;
                let dice = iu.get(14..16).map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]])));
                let sentido = iu.get(16..).map_or_else(Vec::new, |b| b[..dice.min(b.len())].to_vec());
                let o = self.ordenes.get_mut(&etiqueta)?;
                o.estado = Some((estado, sentido));
                // Sin datos encolados no los habrá.
                if o.traslado.is_none() && o.movidos.is_none() {
                    o.movidos = Some(0);
                }
            }
            IU_LEER_YA | IU_ESCRIBIR_YA if !self.corrientes => {
                // Falta el estado, que llega después de los datos.
                if let Err(f) = self.pedir_datos(etiqueta).and_then(|()| self.pedir_estado(etiqueta)) {
                    self.terminar(etiqueta, Some(fallo_usb("UAS, encolando los datos", f)));
                }
            }
            IU_RESPUESTA => {
                let codigo = iu.get(7).copied().unwrap_or(0xff);
                let f = FalloOrden::nuevo(ClaseFallo::Enlace, format!("UAS rechazó la orden con la respuesta {:#04x}", codigo));
                self.terminar(etiqueta, Some(f));
            }
            otro => self.notas.push(format!("unidad de información {:#04x} inesperada (etiqueta {})", otro, etiqueta)),
        }
        None
    }

    fn recoger_datos(&mut self) {
        let etiquetas: Vec<u16> = self.ordenes.keys().copied().collect();
        for e in etiquetas {
            let Some(o) = self.ordenes.get_mut(&e) else { continue };
            let Some(id) = o.traslado else { continue };
            match self.usb.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => {}
                Ok(t) => {
                    o.traslado = None;
                    let n = t.largo.min(o.datos.len()).min(if o.sentido == Direccion::DelAparato { t.datos.len() } else { t.largo });
                    if o.sentido == Direccion::DelAparato {
                        o.datos[..n].copy_from_slice(&t.datos[..n]);
                    }
                    o.movidos = Some(n);
                }
                Err(f) => {
                    o.traslado = None;
                    o.movidos = Some(0);
                    let punto = if o.sentido == Direccion::DelAparato { self.tubos.entrada } else { self.tubos.salida };
                    if f.causa == Causa::Rechazado {
                        let _ = self.usb.despejar(punto);
                    } else {
                        self.terminar(e, Some(fallo_usb("UAS, moviendo los datos", f)));
                    }
                }
            }
        }
    }

    /// Termina las que ya tienen estado y datos.
    fn cerrar_completas(&mut self) {
        let etiquetas: Vec<u16> = self.ordenes.keys().copied().collect();
        for e in etiquetas {
            let Some(o) = self.ordenes.get(&e) else { continue };
            let Some((estado, _)) = &o.estado else { continue };
            if o.movidos.is_some() {
                self.terminar(e, None);
            } else if *estado != 0 {
                // Falló y los datos siguen pedidos. Cancelar un punto corta los
                // de las demás: se rehace todo.
                let (ficha, lun) = (o.ficha, o.lun);
                if let Some(o) = self.ordenes.get_mut(&e) {
                    o.movidos = Some(0);
                }
                let traslado = self.ordenes.get_mut(&e).and_then(|o| o.traslado.take());
                let punto_entrada = self.ordenes.get(&e).map(|o| o.sentido) == Some(Direccion::DelAparato);
                self.terminar(e, None);
                if let Some(id) = traslado {
                    let punto = if punto_entrada { self.tubos.entrada } else { self.tubos.salida };
                    if !self.ordenes.is_empty() {
                        if let Err(f) = self.tarea(REINICIAR_UNIDAD, lun, 0) {
                            self.notas.push(format!("reiniciando la unidad tras la orden {}: {}", ficha, f));
                        }
                        self.vaciar(ClaseFallo::Enlace, "UAS: se rehízo la cola por el fallo de otra orden");
                    } else if let Err(f) = self.usb.cancelar(punto) {
                        self.notas.push(format!("cancelando los datos: {}", f));
                    }
                    while matches!(self.usb.recoger(id), Err(f) if f.causa == Causa::Lleno) {
                        espera::pausa_us(200);
                        if self.usb.ausente() {
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Aborta una orden; si no se deja, reinicia la unidad o el puerto.
    fn abortar(&mut self, etiqueta: u16, clase: ClaseFallo, por: &str) -> Result<(), Fallo> {
        let Some(lun) = self.ordenes.get(&etiqueta).map(|o| o.lun) else { return Ok(()) };
        self.abortadas = self.abortadas.saturating_add(1);
        match self.tarea(ABORTAR_TAREA, lun, etiqueta) {
            Ok(()) => {
                let sola = self.ordenes.len() <= 1;
                if sola {
                    self.vaciar(clase, por);
                } else {
                    // Sus transferencias no se pueden cancelar sin cortar las
                    // de las otras: se rehace la cola.
                    self.terminar(etiqueta, Some(FalloOrden::nuevo(clase, por)));
                    self.reiniciar(lun)?;
                }
                Ok(())
            }
            Err(f) => {
                self.notas.push(format!("ABORT TASK falló: {}", f));
                if let Some(o) = self.ordenes.get_mut(&etiqueta) {
                    o.estado = None;
                }
                self.terminar(etiqueta, Some(FalloOrden::nuevo(clase, por)));
                self.reiniciar(lun)
            }
        }
    }
}

impl Transporte for Uas {
    fn nombre(&self) -> &'static str {
        "UAS"
    }

    fn aparato(&self) -> &dyn AparatoUsb {
        &*self.usb
    }

    /// REPORT LUNS; si no lo sabe, la unidad 0.
    fn unidades(&mut self) -> Vec<u8> {
        let mut b = vec![0u8; 8 + 8 * 32];
        let c = scsi::cdb::listar_luns(b.len() as u32);
        let mut luns: Vec<u8> = Vec::new();
        if let Ok(r) = self.ejecutar(0, &c, Traslado::Leer(&mut b), 5000)
            && r.estado == 0
        {
            let n = b.len().saturating_sub(r.resto as usize);
            luns = scsi::datos::luns(&b[..n]).into_iter().filter_map(|l| u8::try_from(scsi::datos::lun_simple(l)?).ok()).collect();
        }
        if luns.is_empty() {
            luns.push(0);
        }
        luns
    }

    fn ejecutar(&mut self, lun: u8, cdb: &[u8], mut datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        let (bufer, sentido) = match &datos {
            Traslado::Ninguno => (Vec::new(), Direccion::Ninguno),
            Traslado::Leer(b) => (vec![0; b.len()], Direccion::DelAparato),
            Traslado::Escribir(b) => (b.to_vec(), Direccion::AlAparato),
        };
        let sentido = if bufer.is_empty() { Direccion::Ninguno } else { sentido };
        self.interna = self.interna.wrapping_add(1);
        let ficha = INTERNA | self.interna;
        let hasta = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        let mut bufer = bufer;
        while let Err(devuelto) = self.lanzar(ficha, lun, cdb, bufer, sentido, plazo_ms) {
            bufer = devuelto;
            if Instante::ahora() >= hasta {
                return Err(FalloOrden::nuevo(ClaseFallo::Plazo, "UAS: no hubo una etiqueta libre"));
            }
            self.progresar();
            espera::pausa_us(200);
        }
        let mut vueltas = 0u32;
        loop {
            self.progresar();
            if let Some(i) = self.hechas.iter().position(|h| h.ficha == ficha) {
                let h = self.hechas.swap_remove(i);
                if let Traslado::Leer(b) = &mut datos {
                    let n = b.len().min(h.datos.len());
                    b[..n].copy_from_slice(&h.datos[..n]);
                }
                return h.resultado;
            }
            vueltas = vueltas.saturating_add(1);
            if vueltas < 100 { espera::pausa_us(50) } else { espera::pausa_ms(1) }
        }
    }

    fn profundidad(&self) -> u32 {
        u32::from(self.etiquetas)
    }

    fn lanzar(&mut self, ficha: u64, lun: u8, cdb: &[u8], datos: Vec<u8>, sentido: Direccion, plazo_ms: u32) -> Result<(), Vec<u8>> {
        let Some(etiqueta) = self.etiqueta_libre() else { return Err(datos) };
        let sentido = if datos.is_empty() { Direccion::Ninguno } else { sentido };
        let hasta = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        self.ordenes.insert(etiqueta, Orden { ficha, lun, sentido, datos, traslado: None, movidos: None, estado: None, hasta });
        if sentido == Direccion::Ninguno
            && let Some(o) = self.ordenes.get_mut(&etiqueta)
        {
            o.movidos = Some(0);
        }
        if let Err(f) = self.emitir(etiqueta, cdb) {
            // Puede haber quedado algo encolado: se rehace.
            self.terminar(etiqueta, Some(fallo_usb("UAS, enviando la orden", f)));
            self.vaciar(ClaseFallo::Enlace, "UAS: no se pudo enviar una orden");
        }
        Ok(())
    }

    fn progresar(&mut self) {
        self.recoger_datos();
        self.recoger_estados();
        self.cerrar_completas();
        if self.usb.ausente() {
            self.vaciar(ClaseFallo::Ausente, "se desenchufó el aparato");
            return;
        }
        let vencida = self.ordenes.iter().find(|(_, o)| Instante::ahora() >= o.hasta).map(|(e, _)| *e);
        if let Some(e) = vencida
            && let Err(f) = self.abortar(e, ClaseFallo::Plazo, "UAS: la orden no terminó a tiempo")
        {
            self.notas.push(format!("recuperando tras un plazo vencido: {}", f));
        }
    }

    fn hechas(&mut self) -> Vec<Hecha> {
        core::mem::take(&mut self.hechas)
    }

    fn cancelar(&mut self, ficha: u64) -> Result<(), Fallo> {
        let etiqueta = self.ordenes.iter().find(|(_, o)| o.ficha == ficha).map(|(e, _)| *e);
        match etiqueta {
            Some(e) => self.abortar(e, ClaseFallo::Cancelada, "cancelada"),
            None => Ok(()),
        }
    }

    fn reiniciar(&mut self, lun: u8) -> Result<(), Fallo> {
        let tarea = self.tarea(REINICIAR_UNIDAD, lun, 0);
        self.vaciar(ClaseFallo::Enlace, "UAS: se reinició la unidad");
        let Err(f) = tarea else { return Ok(()) };
        self.notas.push(format!("LOGICAL UNIT RESET falló ({}): se reinicia el puerto", f));
        self.reinicios = self.reinicios.saturating_add(1);
        self.usb.reiniciar()?;
        if self.corrientes {
            match self.usb.abrir_corrientes(&[self.tubos.estado, self.tubos.entrada, self.tubos.salida], self.etiquetas + 1) {
                Ok(n) if n >= 2 => self.etiquetas = self.etiquetas.min(n - 1),
                Ok(n) => return Err(Fallo::protocolo(format!("tras reiniciar quedaron {} corrientes", n))),
                Err(f) => self.notas.push(format!("reabriendo las corrientes: {}", f)),
            }
        }
        Ok(())
    }

    fn suspender(&mut self) -> Vec<String> {
        let quedan = self.ordenes.len();
        self.vaciar(ClaseFallo::Suspendido, "UAS: se suspendió el equipo");
        if quedan == 0 { Vec::new() } else { vec![format!("{} órdenes UAS sin terminar al suspender", quedan)] }
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        if self.usb.ausente() {
            return Err(Fallo::ausente("el aparato USB"));
        }
        self.usb.reanudar()?;
        Ok(Vec::new())
    }

    fn describir(&self) -> String {
        format!(
            "UAS con {} etiquetas {}, {} órdenes abortadas, {} reinicios de puerto",
            self.etiquetas,
            if self.corrientes { "por corrientes" } else { "sin corrientes" },
            self.abortadas,
            self.reinicios
        )
    }

    fn notas(&mut self) -> Vec<String> {
        core::mem::take(&mut self.notas)
    }
}
