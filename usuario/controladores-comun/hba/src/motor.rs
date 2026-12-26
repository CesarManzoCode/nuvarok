//! `Controlador`: un `Adaptador` hecho controlador de la familia.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::espera;
use controlador::familias::almacenamiento::{
    Ahorro, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, Datos, FalloOrden, IdUnidad, InfoUnidad, Novedades, Orden, Que,
    Reanudacion, Respuesta, Sentido, Terminada, TipoUnidad, Transporte, estado as en, sabe,
};
use controlador::familias::Comun;
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Tramo, dma};
use controlador::Fallo;
use scsi::{Accion, Comando, Ejecutor, Resultado, Traslado, UnidadScsi, cdb};

use crate::{Adaptador, Final, Hallado, Hecho, Pedido};

/// La ranura de las órdenes que se esperan.
const RANURA_PROPIA: u16 = 0;
/// Búfer de las órdenes que se esperan.
const BYTES_PROPIO: usize = 64 * 1024;
/// Parámetros de una orden (la lista de UNMAP, el sector de WRITE SAME).
const BYTES_PARAMETROS: usize = 4096;
/// Cuánto se espera a que un aborto o un reinicio de destino devuelvan la orden.
const GRACIA_MS: u64 = 15_000;
const MAX_ORDENES: usize = 1024;
const REGISTRO_MAXIMO: usize = 16;

fn ahora_ms() -> u64 {
    u64::try_from(monotonico()).unwrap_or(0) / 1_000_000
}

struct Unidad {
    id: IdUnidad,
    clave: u64,
    scsi: UnidadScsi,
    /// Estado que puso el firmware en la última búsqueda.
    del_firmware: u32,
    /// Ya no está: se la retira cuando vuelvan sus órdenes.
    retirando: Option<String>,
    contadores: Contadores,
    registro: VecDeque<String>,
}

impl Unidad {
    fn info(&self) -> Box<InfoUnidad> {
        let mut i = self.scsi.info.clone();
        i.estado |= self.del_firmware;
        Box::new(i)
    }

    fn anotar(&mut self, linea: String) {
        if self.registro.len() >= REGISTRO_MAXIMO {
            self.registro.pop_front();
        }
        self.registro.push_back(linea);
    }
}

/// En qué va la recuperación de una orden vencida.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Paso {
    Normal,
    Abortada,
    DestinoReiniciado,
}

struct EnCurso {
    orden: Orden,
    comando: Comando,
    intento: u32,
    vence: u64,
    paso: Paso,
    cancelada: bool,
}

struct Espera {
    orden: Orden,
    comando: Comando,
    intento: u32,
    desde: u64,
}

pub struct Controlador<A: Adaptador> {
    a: A,
    dma: Dma,
    unidades: Vec<Unidad>,
    siguiente_id: IdUnidad,
    ranuras: Vec<Option<EnCurso>>,
    /// Órdenes aceptadas que esperan ranura o una pausa antes de repetirse.
    esperan: VecDeque<Espera>,
    propio: Coherente,
    parametros: Coherente,
    hechos: Vec<Hecho>,
    terminadas: Vec<Terminada>,
    cambios: Vec<CambioUnidad>,
    diario: Diario,
    buscar_ya: bool,
    reiniciar_ya: Option<String>,
    suspendido: bool,
    muerto: bool,
    reinicios: u64,
}

/// Lo que hace falta para mandar órdenes y esperarlas.
struct Espera1<'a, A: Adaptador> {
    a: &'a mut A,
    propio: &'a Coherente,
    hechos: &'a mut Vec<Hecho>,
    libre: bool,
    destino: u64,
}

impl<A: Adaptador> Ejecutor for Espera1<'_, A> {
    fn ejecutar(&mut self, orden: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        if let Some(contesta) = self.a.simular(self.destino, orden) {
            return Ok(match contesta {
                Ok(bytes) => {
                    let mut resto = 0;
                    if let Traslado::Leer(b) = datos {
                        let n = bytes.len().min(b.len());
                        b.fill(0);
                        if let (Some(d), Some(o)) = (b.get_mut(..n), bytes.get(..n)) {
                            d.copy_from_slice(o);
                        }
                        resto = (b.len() - n) as u32;
                    }
                    Resultado { estado: scsi::estado::BIEN, sentido: Vec::new(), resto }
                }
                Err((clave, asc, ascq)) => Resultado {
                    estado: scsi::estado::REVISAR,
                    sentido: crate::util::sentido_fijo(clave, asc, ascq),
                    resto: 0,
                },
            });
        }
        if !self.libre {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, "una orden anterior sigue dentro del controlador"));
        }
        let (largo, direccion) = match &datos {
            Traslado::Ninguno => (0, Sentido::Ninguno),
            Traslado::Leer(b) => (b.len(), Sentido::DelAparato),
            Traslado::Escribir(b) => (b.len(), Sentido::AlAparato),
        };
        if largo > BYTES_PROPIO {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} bytes en una orden propia", largo)));
        }
        if let Traslado::Escribir(b) = &datos {
            self.propio.copiar_a(0, b);
        } else if largo != 0 {
            self.propio.poner_cero(0, largo);
        }
        let tramos = [Tramo { bus: self.propio.bus(), largo }];
        dma::publicar();
        self.a.mandar(&Pedido {
            ranura: RANURA_PROPIA,
            destino: self.destino,
            cdb: orden,
            tramos: if largo == 0 { &[] } else { &tramos },
            largo: largo as u32,
            direccion,
            plazo_ms,
        })?;
        self.a.empujar();
        let mut fin = self.esperar(u64::from(plazo_ms));
        if fin.is_none() {
            let _ = self.a.abortar(RANURA_PROPIA);
            self.a.empujar();
            fin = self.esperar(GRACIA_MS);
            if fin.is_none() {
                // La ranura queda ocupada: la libera el reinicio del controlador.
                self.libre = false;
            }
            return Err(FalloOrden::nuevo(ClaseFallo::Plazo, format!("la orden {:02x} no terminó en {} ms", orden.first().copied().unwrap_or(0), plazo_ms)));
        }
        match fin {
            Some(Final::Scsi(r)) => {
                dma::recoger();
                if let Traslado::Leer(b) = datos {
                    self.propio.copiar_de(0, b);
                }
                Ok(r)
            }
            Some(Final::Fallo(f)) => Err(f),
            _ => Err(FalloOrden::nuevo(ClaseFallo::MedioCambiado, "el controlador pidió repetir la orden")),
        }
    }
}

impl<A: Adaptador> Espera1<'_, A> {
    /// Espera lo que vuelva por la ranura propia; lo demás queda para después.
    fn esperar(&mut self, plazo_ms: u64) -> Option<Final> {
        let (a, hechos) = (&mut *self.a, &mut *self.hechos);
        let mut fin = None;
        espera::hasta(plazo_ms.saturating_mul(1000), || {
            let desde = hechos.len();
            a.recoger(hechos);
            if let Some(n) = hechos.iter().skip(desde).position(|h| h.ranura == RANURA_PROPIA) {
                fin = Some(hechos.remove(desde + n).fin);
            }
            fin.is_some() || a.ausente()
        });
        fin
    }
}

impl<A: Adaptador> Controlador<A> {
    /// Toma el adaptador ya en marcha y busca sus unidades.
    pub fn nuevo(a: A, diario: Diario) -> Result<Controlador<A>, Fallo> {
        let dma = a.dma();
        let n = usize::from(a.ranuras()).clamp(2, MAX_ORDENES);
        let propio = dma.coherente(BYTES_PROPIO)?;
        let parametros = dma.coherente(n * BYTES_PARAMETROS)?;
        let mut ranuras = Vec::new();
        ranuras.resize_with(n, || None);
        let mut c = Controlador {
            a,
            dma,
            unidades: Vec::new(),
            siguiente_id: 1,
            ranuras,
            esperan: VecDeque::new(),
            propio,
            parametros,
            hechos: Vec::new(),
            terminadas: Vec::new(),
            cambios: Vec::new(),
            diario,
            buscar_ya: false,
            reiniciar_ya: None,
            suspendido: false,
            muerto: false,
            reinicios: 0,
        };
        c.rastrear()?;
        Ok(c)
    }

    fn ejecutor(&mut self, destino: u64) -> Espera1<'_, A> {
        Espera1 { a: &mut self.a, propio: &self.propio, hechos: &mut self.hechos, libre: true, destino }
    }

    // --- Unidades ----------------------------------------------------------------------

    /// Compara lo que hay ahora con lo conocido.
    fn rastrear(&mut self) -> Result<(), Fallo> {
        self.buscar_ya = false;
        let hallados = self.a.listar()?;
        for u in &mut self.unidades {
            if u.retirando.is_none() && !hallados.iter().any(|h| h.clave == u.clave) {
                u.retirando = Some(String::from("el controlador ya no la presenta"));
            }
        }
        for h in hallados {
            match self.unidades.iter().position(|u| u.clave == h.clave && u.retirando.is_none()) {
                Some(n) => self.actualizar(n, h),
                None => self.agregar(h),
            }
        }
        self.retirar();
        Ok(())
    }

    fn agregar(&mut self, h: Hallado) {
        let mut ej = self.ejecutor(h.clave);
        match UnidadScsi::descubrir(&mut ej, h.base, h.rarezas, 5_000) {
            Ok(Some(mut scsi)) => {
                // El firmware maneja la energía y los medios de sus volúmenes.
                if scsi.info.transporte == Transporte::Raid {
                    scsi.info.sabe &= !(sabe::EXPULSAR | sabe::CRUDA_ATA);
                }
                // Lo que contesta el propio adaptador no admite órdenes crudas.
                if self.a.simular(h.clave, &[0; 6]).is_some() {
                    scsi.info.sabe &= !sabe::CRUDA_SCSI;
                }
                scsi.info.aviso = self.a.modo_interrupcion().into();
                scsi.info.cola = self.ranuras.len() as u32 - 1;
                let id = self.siguiente_id;
                self.siguiente_id = self.siguiente_id.wrapping_add(1).max(1);
                let u = Unidad {
                    id,
                    clave: h.clave,
                    scsi,
                    del_firmware: h.estado,
                    retirando: None,
                    contadores: Contadores::default(),
                    registro: VecDeque::new(),
                };
                self.cambios.push(CambioUnidad::Nueva { id, info: u.info() });
                self.unidades.push(u);
            }
            Ok(None) => {}
            Err(f) => self.diario.avisar(format!("no se pudo reconocer la unidad {:#x}: {}", h.clave, f)),
        }
    }

    fn actualizar(&mut self, n: usize, h: Hallado) {
        let Some(u) = self.unidades.get(n) else { return };
        let (clave, removible, sin_medio, identidad) =
            (u.clave, u.scsi.info.sabe(sabe::REMOVIBLE), u.scsi.info.sectores == 0, u.scsi.info.identificador.clone());
        // La misma dirección con otro aparato dentro es otra unidad.
        if !h.base.identificador.is_empty() && !identidad.is_empty() && h.base.identificador != identidad {
            if let Some(u) = self.unidades.get_mut(n) {
                u.retirando = Some(String::from("en su lugar hay otra"));
            }
            self.agregar(h);
            return;
        }
        let mut cambio = false;
        let es_disco = self.unidades.get(n).is_some_and(|u| matches!(u.scsi.info.tipo, TipoUnidad::Disco | TipoUnidad::Optica));
        if es_disco && (removible || sin_medio || self.unidades.get(n).is_some_and(|u| u.scsi.info.transporte == Transporte::Raid)) {
            let mut ej = Espera1 { a: &mut self.a, propio: &self.propio, hechos: &mut self.hechos, libre: true, destino: clave };
            if let Some(u) = self.unidades.get_mut(n) {
                match u.scsi.revisar_medio(&mut ej) {
                    Ok(c) => cambio = c,
                    Err(f) => u.anotar(format!("{}", f)),
                }
            }
        }
        if let Some(u) = self.unidades.get_mut(n) {
            if u.del_firmware != h.estado {
                u.del_firmware = h.estado;
                cambio = true;
            }
            if cambio {
                self.cambios.push(CambioUnidad::Cambio { id: u.id, info: u.info() });
            }
        }
    }

    /// Retira las que se fueron y ya no tienen nada dentro del aparato.
    fn retirar(&mut self) {
        let dentro = |id: IdUnidad, r: &[Option<EnCurso>]| r.iter().flatten().any(|e| e.orden.unidad == id);
        let mut n = 0;
        while n < self.unidades.len() {
            let u = &self.unidades[n];
            if u.retirando.is_none() || dentro(u.id, &self.ranuras) {
                n += 1;
                continue;
            }
            let u = self.unidades.remove(n);
            let mut i = 0;
            while i < self.esperan.len() {
                if self.esperan[i].orden.unidad == u.id {
                    if let Some(e) = self.esperan.remove(i) {
                        self.terminar(e.orden, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")));
                    }
                } else {
                    i += 1;
                }
            }
            self.cambios.push(CambioUnidad::Retirada { id: u.id, motivo: u.retirando.unwrap_or_default() });
        }
    }

    // --- Órdenes -----------------------------------------------------------------------

    fn terminar(&mut self, orden: Orden, resultado: Result<Respuesta, FalloOrden>) {
        if let Some(u) = self.unidades.iter_mut().find(|u| u.id == orden.unidad) {
            u.contadores.ordenes = u.contadores.ordenes.saturating_add(1);
            match &resultado {
                Ok(_) => {
                    if let Que::Leer { sectores, .. } = orden.que {
                        u.contadores.sectores_leidos = u.contadores.sectores_leidos.saturating_add(u64::from(sectores));
                    }
                    if let Que::Escribir { sectores, .. } = orden.que {
                        u.contadores.sectores_escritos = u.contadores.sectores_escritos.saturating_add(u64::from(sectores));
                    }
                }
                Err(f) => {
                    u.contadores.errores = u.contadores.errores.saturating_add(1);
                    u.anotar(format!("{}: {}", orden.que.nombre(), f));
                }
            }
        }
        self.terminadas.push(Terminada { id: orden.id, resultado, datos: orden.datos });
    }

    fn ranura_libre(&self) -> Option<u16> {
        (1..self.ranuras.len()).find(|&n| self.ranuras[n].is_none()).map(|n| n as u16)
    }

    /// Manda una orden ya traducida por una ranura libre.
    fn lanzar(&mut self, ranura: u16, orden: Orden, comando: Comando, intento: u32) {
        let Some(destino) = self.unidades.iter().find(|u| u.id == orden.unidad && u.retirando.is_none()).map(|u| u.clave) else {
            return self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")));
        };
        let suelto;
        let tramos: &[Tramo] = if comando.parametros.is_empty() {
            match &orden.datos {
                Datos::Dma(t) => t,
                _ => &[],
            }
        } else {
            let n = comando.parametros.len();
            if n > BYTES_PARAMETROS {
                return self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} bytes de parámetros", n))));
            }
            let lugar = usize::from(ranura) * BYTES_PARAMETROS;
            self.parametros.copiar_a(lugar, &comando.parametros);
            suelto = [Tramo { bus: self.parametros.bus_en(lugar), largo: n }];
            &suelto
        };
        let largo = tramos.iter().fold(0u64, |s, t| s.saturating_add(t.largo as u64));
        let Ok(largo) = u32::try_from(largo) else {
            return self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Argumento, "más de 4 GiB en una orden")));
        };
        if comando.direccion != Sentido::Ninguno && largo == 0 {
            return self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Argumento, "la orden mueve datos y no trae memoria fijada")));
        }
        let plazo_ms = if orden.plazo_ms != 0 { orden.plazo_ms } else { comando.plazo_ms };
        dma::publicar();
        let pedido = Pedido { ranura, destino, cdb: &comando.cdb, tramos, largo, direccion: comando.direccion, plazo_ms };
        match self.a.mandar(&pedido) {
            Ok(()) => {
                let vence = ahora_ms().saturating_add(u64::from(plazo_ms));
                if let Some(r) = self.ranuras.get_mut(usize::from(ranura)) {
                    *r = Some(EnCurso { orden, comando, intento, vence, paso: Paso::Normal, cancelada: false });
                }
            }
            Err(f) => self.terminar(orden, Err(f)),
        }
    }

    /// Lanza lo que espera y ya puede salir.
    fn despachar(&mut self) {
        if self.suspendido || self.muerto {
            return;
        }
        let ahora = ahora_ms();
        let mut i = 0;
        while i < self.esperan.len() {
            if self.esperan[i].desde > ahora {
                i += 1;
                continue;
            }
            let Some(ranura) = self.ranura_libre() else { break };
            if let Some(e) = self.esperan.remove(i) {
                self.lanzar(ranura, e.orden, e.comando, e.intento);
            }
        }
        self.a.empujar();
    }

    /// Procesa lo que devolvió el aparato.
    fn cosechar(&mut self) {
        self.a.recoger(&mut self.hechos);
        let hechos = core::mem::take(&mut self.hechos);
        dma::recoger();
        for h in hechos {
            let Some(e) = self.ranuras.get_mut(usize::from(h.ranura)).and_then(Option::take) else {
                // La de una orden propia que venció: ya se contestó.
                continue;
            };
            self.resolver(e, h.fin);
        }
    }

    fn resolver(&mut self, e: EnCurso, fin: Final) {
        let EnCurso { orden, comando, intento, cancelada, paso, .. } = e;
        if cancelada {
            return self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Cancelada, "se canceló")));
        }
        let Some(n) = self.unidades.iter().position(|u| u.id == orden.unidad) else {
            return self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")));
        };
        let repetir = |c: &mut Controlador<A>, orden: Orden, comando: Comando, tras_ms: u32| {
            if let Some(u) = c.unidades.get_mut(n) {
                u.contadores.reintentos = u.contadores.reintentos.saturating_add(1);
            }
            c.esperan.push_back(Espera { orden, comando, intento: intento + 1, desde: ahora_ms() + u64::from(tras_ms) });
        };
        let retirada = self.unidades[n].retirando.is_some();
        match fin {
            _ if retirada => self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está"))),
            Final::Repetir if intento < scsi::unidad::MAX_INTENTOS => repetir(self, orden, comando, 100),
            Final::Repetir => self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Aparato, "no se pudo ejecutar tras varios intentos"))),
            Final::Fallo(f) => {
                if f.clase == ClaseFallo::Ausente {
                    self.buscar_ya = true;
                }
                // Lo que vuelve abortado porque venció se informa como plazo.
                let f = if paso != Paso::Normal && f.clase == ClaseFallo::Cancelada {
                    FalloOrden::nuevo(ClaseFallo::Plazo, format!("no terminó a tiempo: {}", f.texto))
                } else {
                    f
                };
                self.terminar(orden, Err(f));
            }
            Final::Scsi(r) => {
                let largo = if comando.parametros.is_empty() { orden.datos.largo() } else { comando.parametros.len() };
                if let Some(s) = scsi::Sentido::leer(&r.sentido) {
                    // Cambió la lista de LUN, o la capacidad.
                    if matches!((s.asc, s.ascq), (0x3f, 0x0e) | (0x2a, 0x09)) {
                        self.buscar_ya = true;
                    }
                }
                match self.unidades[n].scsi.interpretar(&orden.que, &r, largo as u32, intento) {
                    Accion::Terminar(res) => self.terminar(orden, res),
                    Accion::Reintentar { tras_ms } => repetir(self, orden, comando, tras_ms),
                    Accion::Arrancar => {
                        let clave = self.unidades[n].clave;
                        let arrancada = self.ejecutor(clave).ejecutar(&cdb::arrancar(true, false), Traslado::Ninguno, scsi::unidad::PLAZO_LARGO_MS);
                        match arrancada {
                            Ok(_) => repetir(self, orden, comando, 100),
                            Err(f) => self.terminar(orden, Err(f.en("arrancar la unidad"))),
                        }
                    }
                }
            }
        }
    }

    // --- Plazos y recuperación ---------------------------------------------------------

    fn vencer(&mut self) {
        let ahora = ahora_ms();
        for n in 1..self.ranuras.len() {
            let Some(e) = self.ranuras[n].as_mut() else { continue };
            if e.vence > ahora {
                continue;
            }
            e.vence = ahora + GRACIA_MS;
            let (unidad, paso, que) = (e.orden.unidad, e.paso, e.orden.que.nombre());
            let clave = self.unidades.iter().find(|u| u.id == unidad).map(|u| u.clave);
            match (paso, clave) {
                (Paso::Normal, _) => {
                    e.paso = Paso::Abortada;
                    self.diario.avisar(format!("{} venció en la ranura {}: se aborta", que, n));
                    if let Err(f) = self.a.abortar(n as u16) {
                        self.diario.anotar(format!("{}", f));
                        if let Some(e) = self.ranuras[n].as_mut() {
                            e.vence = ahora;
                        }
                    }
                }
                (Paso::Abortada, Some(clave)) => {
                    e.paso = Paso::DestinoReiniciado;
                    self.diario.avisar(format!("{} no volvió: se reinicia la unidad", que));
                    if let Err(f) = self.a.reiniciar_destino(clave) {
                        self.diario.avisar(format!("{}", f));
                        if let Some(e) = self.ranuras[n].as_mut() {
                            e.vence = ahora;
                        }
                    }
                    if let Some(u) = self.unidades.iter_mut().find(|u| u.clave == clave) {
                        u.contadores.recuperaciones = u.contadores.recuperaciones.saturating_add(1);
                    }
                }
                _ => self.reiniciar_ya = Some(format!("{} no volvió ni reiniciando la unidad", que)),
            }
        }
        self.a.empujar();
    }

    /// Reinicia el controlador y repite lo que tenía dentro.
    fn recuperar(&mut self, motivo: &str) -> Result<(), Fallo> {
        if self.muerto {
            return Err(Fallo::ausente("el controlador ya no se pudo recuperar"));
        }
        self.reiniciar_ya = None;
        self.diario.avisar(format!("se reinicia el controlador: {}", motivo));
        self.reinicios = self.reinicios.saturating_add(1);
        // Lo que ya volvió se cuenta antes de que el reinicio lo borre.
        self.cosechar();
        let resultado = self.a.reiniciar();
        self.hechos.clear();
        if let Err(f) = &resultado {
            // Sin bus maestro ya no toca memoria: se puede terminar todo.
            self.a.apagar();
            self.muerto = true;
            self.diario.avisar(format!("el controlador no volvió: {}", f));
        }
        for n in 0..self.ranuras.len() {
            let Some(e) = self.ranuras[n].take() else { continue };
            let EnCurso { orden, comando, intento, cancelada, .. } = e;
            if cancelada {
                self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Cancelada, "se canceló")));
            } else if !self.muerto && intento < 2 {
                self.esperan.push_back(Espera { orden, comando, intento: intento + 1, desde: 0 });
            } else {
                self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("se reinició el controlador: {}", motivo))));
            }
        }
        if self.muerto {
            while let Some(e) = self.esperan.pop_front() {
                self.terminar(e.orden, Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("el controlador no volvió: {}", motivo))));
            }
            for u in &mut self.unidades {
                u.del_firmware |= en::CAIDA;
                self.cambios.push(CambioUnidad::Cambio { id: u.id, info: u.info() });
            }
        }
        self.buscar_ya = !self.muerto;
        resultado
    }

    fn mirar(&mut self) {
        if self.suspendido || self.muerto {
            return;
        }
        if let Err(f) = self.a.revisar() {
            self.reiniciar_ya = Some(f.texto);
        }
        self.cosechar();
        self.vencer();
        if let Some(motivo) = self.reiniciar_ya.take() {
            let _ = self.recuperar(&motivo);
        }
        if self.a.cambios() {
            self.buscar_ya = true;
        }
        if self.buscar_ya
            && !self.muerto
            && let Err(f) = self.rastrear()
        {
            self.diario.avisar(format!("no se pudo mirar qué unidades hay: {}", f));
        }
        self.retirar();
        self.despachar();
    }

    /// Espera a que vuelva todo lo que está dentro.
    fn drenar(&mut self) {
        let limite = ahora_ms() + 30_000;
        while (self.ranuras.iter().any(Option::is_some) || !self.esperan.is_empty()) && ahora_ms() < limite && !self.a.ausente() {
            self.despachar();
            self.cosechar();
            espera::pausa_ms(1);
        }
        if self.ranuras.iter().any(Option::is_some) && !self.a.ausente() {
            let _ = self.recuperar("quedaron órdenes dentro al dormir o salir");
        }
        while let Some(e) = self.esperan.pop_front() {
            self.terminar(e.orden, Err(FalloOrden::nuevo(ClaseFallo::Suspendido, "no llegó a salir")));
        }
    }

    /// Deja en el medio las cachés de los discos y la del controlador.
    fn asentar(&mut self) -> Vec<String> {
        let mut lineas = Vec::new();
        if self.muerto || self.a.ausente() {
            return lineas;
        }
        let claves: Vec<u64> = self.unidades.iter().filter(|u| u.scsi.info.sabe(sabe::VACIAR) && u.retirando.is_none()).map(|u| u.clave).collect();
        for clave in claves {
            let r = self.ejecutor(clave).ejecutar(&cdb::vaciar(), Traslado::Ninguno, scsi::unidad::PLAZO_LARGO_MS);
            match r {
                Ok(r) if r.estado == scsi::estado::BIEN => {}
                Ok(r) => lineas.push(format!("unidad {:#x}: {}", clave, scsi::unidad::fallo_de("vaciar su caché", &r))),
                Err(f) => lineas.push(format!("unidad {:#x}: {}", clave, f)),
            }
        }
        match self.a.vaciar_cache() {
            Ok(()) => lineas.push(String::from("cachés vaciadas")),
            Err(f) => lineas.push(format!("la caché del controlador: {}", f)),
        }
        for l in &lineas {
            self.diario.anotar(l.clone());
        }
        lineas
    }
}

impl<A: Adaptador> Comun for Controlador<A> {
    fn describir(&self) -> String {
        format!("{}\n{} unidades, {} reinicios del controlador", self.a.describir(), self.unidades.len(), self.reinicios)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.a.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.suspendido {
            return Vec::new();
        }
        self.drenar();
        let lineas = self.asentar();
        self.a.suspender();
        self.suspendido = true;
        lineas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if !self.suspendido {
            return Ok(Reanudacion::default());
        }
        let retomado = self.a.reanudar()?;
        self.suspendido = false;
        self.muerto = false;
        self.rastrear()?;
        Ok(Reanudacion { retomado, ..Reanudacion::default() })
    }
}

impl<A: Adaptador> ControladorAlmacenamiento for Controlador<A> {
    fn dma(&self) -> Option<Dma> {
        Some(self.dma.clone())
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        if self.suspendido || self.muerto {
            let clase = if self.muerto { ClaseFallo::Aparato } else { ClaseFallo::Suspendido };
            self.terminar(orden, Err(FalloOrden::nuevo(clase, "el controlador no está en marcha")));
            return Ok(());
        }
        let Some(n) = self.unidades.iter().position(|u| u.id == orden.unidad && u.retirando.is_none()) else {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")));
            return Ok(());
        };
        if let Que::Salud = orden.que {
            let clave = self.unidades[n].clave;
            let mut ej = Espera1 { a: &mut self.a, propio: &self.propio, hechos: &mut self.hechos, libre: true, destino: clave };
            let r = self.unidades[n].scsi.salud(&mut ej).map(|s| Respuesta::Salud(Box::new(s)));
            self.terminar(orden, r);
            return Ok(());
        }
        let Some(ranura) = self.ranura_libre() else { return Err(orden) };
        match self.unidades[n].scsi.traducir(&orden.que) {
            Ok(Some(comando)) => self.lanzar(ranura, orden, comando, 0),
            Ok(None) => self.terminar(orden, Ok(Respuesta::Nada)),
            Err(f) => self.terminar(orden, Err(f)),
        }
        Ok(())
    }

    fn empujar(&mut self) {
        self.a.empujar();
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) {
        if self.suspendido {
            return;
        }
        self.a.atender(numero);
        self.cosechar();
        if self.a.cambios() {
            self.buscar_ya = true;
        }
        self.despachar();
    }

    fn revisar(&mut self) {
        self.mirar();
    }

    fn espera_ms(&self) -> u32 {
        if self.buscar_ya || !self.esperan.is_empty() {
            50
        } else if self.ranuras.iter().any(Option::is_some) {
            250
        } else {
            1000
        }
    }

    fn novedades(&mut self) -> Novedades {
        Novedades { terminadas: core::mem::take(&mut self.terminadas), cambios: core::mem::take(&mut self.cambios), ofrecidos: Vec::new() }
    }

    fn cancelar(&mut self, id: u64) -> Result<(), Fallo> {
        if let Some(i) = self.esperan.iter().position(|e| e.orden.id == id) {
            if let Some(e) = self.esperan.remove(i) {
                self.terminar(e.orden, Err(FalloOrden::nuevo(ClaseFallo::Cancelada, "se canceló")));
            }
            return Ok(());
        }
        let Some(n) = self.ranuras.iter().position(|r| r.as_ref().is_some_and(|e| e.orden.id == id)) else { return Ok(()) };
        self.a.abortar(n as u16)?;
        if let Some(e) = self.ranuras[n].as_mut() {
            e.cancelada = true;
        }
        self.a.empujar();
        Ok(())
    }

    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        let clave = self.unidades.iter().find(|u| u.id == id).map(|u| u.clave).ok_or_else(|| Fallo::ausente("la unidad"))?;
        self.a.reiniciar_destino(clave)?;
        self.a.empujar();
        Ok(())
    }

    fn ahorrar(&mut self, id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        let u = self.unidades.iter().find(|u| u.id == id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        let (clave, transporte) = (u.clave, u.scsi.info.transporte);
        match cuanto {
            Ahorro::ComoEstaba => Ok(()),
            Ahorro::DormirYa if transporte != Transporte::Raid => {
                let r = self.ejecutor(clave).ejecutar(&cdb::energia(3), Traslado::Ninguno, scsi::unidad::PLAZO_LARGO_MS);
                match r {
                    Ok(r) if r.estado == scsi::estado::BIEN => Ok(()),
                    Ok(r) => Err(Fallo::protocolo(format!("{}", scsi::unidad::fallo_de("detener la unidad", &r)))),
                    Err(f) => Err(Fallo::protocolo(format!("{}", f))),
                }
            }
            _ => Err(Fallo::no_soportado("ese ahorro: en este controlador lo decide su firmware")),
        }
    }

    fn buscar(&mut self) -> Result<(), Fallo> {
        self.rastrear()
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        self.unidades.iter().find(|u| u.id == id).map(|u| u.contadores.clone()).unwrap_or_default()
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        self.unidades.iter().find(|u| u.id == id).map(|u| u.registro.iter().cloned().collect()).unwrap_or_default()
    }
}

impl<A: Adaptador> Drop for Controlador<A> {
    fn drop(&mut self) {
        if !self.suspendido && !self.a.ausente() && !self.muerto {
            self.drenar();
            self.asentar();
        }
        self.a.apagar();
    }
}
