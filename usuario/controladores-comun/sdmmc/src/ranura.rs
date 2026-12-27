//! El estado de una ranura y lo que se hace con ella: identificar lo que entra,
//! ejecutar órdenes sueltas con sus reintentos y retirarlo cuando sale.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::buses::sdio::AparatoSdio;
use controlador::espera;
use controlador::familias::almacenamiento::{
    Aviso, CambioBus, CambioUnidad, ClaseFallo, Contadores, Cruda, Datos, FalloOrden, Medio, Novedades, Ofrecido, Orden,
    Que, Rango, Respuesta, RespuestaCruda, Salud,
};
use controlador::modulo::Diario;
use controlador::pci::Tramo;
use controlador::Fallo;

use crate::anfitrion::{Anfitrion, Capacidades, Carga, Comando, ErrorBus, Formato};
use crate::cola::Cola;
use crate::identificar::{Cosa, identificar};
use crate::mmc::{self, Particion};
use crate::protocolo::{self as p, fallo};
use crate::registros::{entero, ext};
use crate::sdio::{self, Puerto};
use crate::tarjeta::{Familia, NIVEL_MINIMO, Tarjeta};
use crate::{sd, unidades};

/// Veces que se intenta una orden.
const INTENTOS: u32 = 3;
/// Errores de señal seguidos tras los que se baja la velocidad.
const ERRORES_PARA_BAJAR: u32 = 3;
const PLAZO_DATOS_MS: u32 = 10_000;

pub struct Ranura {
    pub numero: u32,
    pub puerto: Arc<Mutex<Puerto>>,
    pub cap: Capacidades,
    pub aviso: Aviso,
    pub nivel: u8,
    pub tarjeta: Option<Tarjeta>,
    pub partes: Vec<(Particion, u64)>,
    arranque_abierto: bool,
    seguro: bool,
    /// Lugares SDIO publicados.
    pub sdio: Vec<String>,
    /// La identificación falló: no se reintenta hasta que la tarjeta salga.
    pub fallo: Option<String>,
    /// Se pidió expulsar: no se vuelve a tomar hasta sacarla.
    expulsada: bool,
    express: bool,
    errores_de_senal: u32,
    /// La eMMC está dormida (CMD5).
    dormida: bool,
    pub contadores: Contadores,
    pub ultima_actividad: Instante,
    ultimo_mantenimiento: Instante,
    pub cola: Option<Cola>,
    pub cola_activa: bool,
    pub en_cola: Vec<Option<(Orden, Instante)>>,
}

fn invalida(texto: String) -> FalloOrden {
    FalloOrden::nuevo(ClaseFallo::Argumento, texto)
}

fn de_bus(e: ErrorBus, lba: Option<u64>) -> FalloOrden {
    let texto = e.texto.clone();
    let clase = match e.clase {
        crate::anfitrion::Clase::Datos => ClaseFallo::Medio,
        crate::anfitrion::Clase::Plazo => ClaseFallo::Plazo,
        crate::anfitrion::Clase::SinTarjeta => ClaseFallo::Ausente,
        crate::anfitrion::Clase::SinRespuesta | crate::anfitrion::Clase::Respuesta => ClaseFallo::Enlace,
        crate::anfitrion::Clase::Dma | crate::anfitrion::Clase::Anfitrion => ClaseFallo::Aparato,
    };
    FalloOrden::nuevo(clase, texto).en_lba(lba)
}

/// Los primeros `bytes` de la lista de tramos.
fn recortar_tramos(tramos: &[Tramo], bytes: usize) -> Option<Vec<Tramo>> {
    let mut quedan = bytes;
    let mut v = Vec::new();
    for t in tramos {
        if quedan == 0 {
            break;
        }
        let n = t.largo.min(quedan);
        v.push(Tramo { bus: t.bus, largo: n });
        quedan -= n;
    }
    (quedan == 0).then_some(v)
}

impl Ranura {
    pub fn nueva(numero: u32, anfitrion: Box<dyn Anfitrion>, aviso: Aviso) -> Ranura {
        let cap = anfitrion.capacidades();
        Ranura {
            numero,
            puerto: Arc::new(Mutex::new(Puerto { anfitrion, sdio: None })),
            cap,
            aviso,
            nivel: 0,
            tarjeta: None,
            partes: Vec::new(),
            arranque_abierto: false,
            seguro: false,
            sdio: Vec::new(),
            fallo: None,
            expulsada: false,
            express: false,
            errores_de_senal: 0,
            dormida: false,
            contadores: Contadores::default(),
            ultima_actividad: Instante::ahora(),
            ultimo_mantenimiento: Instante::ahora(),
            cola: None,
            cola_activa: false,
            en_cola: Vec::new(),
        }
    }

    pub fn ocupada(&self) -> bool {
        self.tarjeta.is_some() || !self.sdio.is_empty() || self.express
    }

    pub fn id(&self, parte: Particion) -> u32 {
        (self.numero << 4) | u32::from(parte.acceso())
    }

    pub fn parte_de(&self, id: u32) -> Option<(Particion, u64)> {
        if id >> 4 != self.numero {
            return None;
        }
        self.partes.iter().copied().find(|(p, _)| u32::from(p.acceso()) == id & 0xF)
    }

    fn contexto(&self) -> unidades::Contexto<'_> {
        unidades::Contexto {
            ranura: self.numero,
            cap: &self.cap,
            aviso: self.aviso,
            seguro: self.seguro,
            arranque_abierto: self.arranque_abierto,
        }
    }

    pub fn anunciar(&self, parte: Particion, sectores: u64, nueva: bool, n: &mut Novedades) {
        let Some(t) = &self.tarjeta else {
            return;
        };
        let info = Box::new(unidades::informacion(t, parte, sectores, &self.contexto()));
        let id = self.id(parte);
        n.cambios.push(if nueva { CambioUnidad::Nueva { id, info } } else { CambioUnidad::Cambio { id, info } });
    }

    fn anunciar_todas(&self, nueva: bool, n: &mut Novedades) {
        for &(parte, sectores) in &self.partes {
            self.anunciar(parte, sectores, nueva, n);
        }
    }

    /// Identifica lo que haya en la ranura y lo publica.
    pub fn tomar(&mut self, diario: &mut Diario, n: &mut Novedades) {
        let puerto = self.puerto.clone();
        let mut guarda = puerto.tomar();
        let a = guarda.anfitrion.as_mut();
        if !a.presente() {
            return;
        }
        a.reposar(false);
        let numero = self.numero;
        let resultado = identificar(a, self.nivel, |linea| diario.anotar(format!("ranura {}: {}", numero, linea)));
        self.errores_de_senal = 0;
        self.dormida = false;
        match resultado {
            Err(f) => {
                diario.avisar(format!("ranura {}: no se pudo tomar la tarjeta: {}", numero, f.texto));
                self.fallo = Some(f.texto);
            }
            Ok((Cosa::Express, _)) => {
                diario.avisar(format!("ranura {}: SD Express cedida a PCIe; la maneja el controlador NVMe", numero));
                self.express = true;
            }
            Ok((Cosa::Sdio(mut estado), nivel)) => {
                self.nivel = nivel;
                estado.generacion = guarda.sdio.as_ref().map_or(1, |s| s.generacion.wrapping_add(1));
                for linea in &estado.notas {
                    diario.anotar(format!("ranura {}: {}", numero, linea));
                }
                let funciones = estado.funciones.clone();
                let generacion = estado.generacion;
                guarda.sdio = Some(estado);
                for f in funciones {
                    let lugar = format!("sdio:{}:{}", numero, f.numero);
                    diario.anotar(format!(
                        "ranura {}: función SDIO {} de {:04x}:{:04x}, clase {:#04x}",
                        numero, f.numero, f.fabricante, f.aparato, f.clase
                    ));
                    let aparato: Box<dyn AparatoSdio> = Box::new(sdio::Aparato::nuevo(puerto.clone(), generacion, f, self.cap));
                    n.ofrecidos.push(CambioBus::Nuevo { lugar: lugar.clone(), que: Ofrecido::Sdio(aparato) });
                    self.sdio.push(lugar);
                }
            }
            Ok((Cosa::Memoria(mut t), nivel)) => {
                self.nivel = nivel;
                self.seguro = a.protegida();
                self.partes = match t.familia {
                    Familia::Mmc => mmc::particiones(&t),
                    Familia::Sd => vec![(Particion::Usuario, t.sectores)],
                };
                if t.cola > 0 {
                    t.cola = t.cola.min(32);
                }
                diario.anotar(format!(
                    "ranura {}: {} {} de {} sectores, {}",
                    numero,
                    if t.familia == Familia::Sd { "SD" } else { "eMMC" },
                    t.cid.producto,
                    t.sectores,
                    t.describir_bus()
                ));
                self.tarjeta = Some(t);
                self.anunciar_todas(true, n);
            }
        }
        self.ultima_actividad = Instante::ahora();
    }

    /// La tarjeta se fue (o hay que soltarla): retira lo publicado y apaga.
    pub fn soltar(&mut self, motivo: &str, n: &mut Novedades) {
        for &(parte, _) in &self.partes {
            n.cambios.push(CambioUnidad::Retirada { id: self.id(parte), motivo: String::from(motivo) });
        }
        self.partes.clear();
        for lugar in self.sdio.drain(..) {
            n.ofrecidos.push(CambioBus::Retirado { lugar });
        }
        // Las órdenes encoladas se terminan como ausentes.
        for hueco in &mut self.en_cola {
            if let Some((orden, _)) = hueco.take() {
                n.terminadas.push(controlador::familias::almacenamiento::Terminada {
                    id: orden.id,
                    resultado: Err(FalloOrden::nuevo(ClaseFallo::Ausente, motivo)),
                    datos: orden.datos,
                });
            }
        }
        let puerto = self.puerto.clone();
        let mut guarda = puerto.tomar();
        if let Some(e) = guarda.sdio.as_mut() {
            // Los aparatos publicados dejan de servir.
            e.generacion = e.generacion.wrapping_add(1);
        }
        let a = guarda.anfitrion.as_mut();
        a.interrupcion_tarjeta(false);
        if self.cola_activa {
            if let Some(c) = self.cola.as_mut() {
                let _ = c.parar(a);
            }
            self.cola_activa = false;
        }
        let _ = a.recuperar();
        let _ = a.apagar();
        self.tarjeta = None;
        self.express = false;
        self.seguro = false;
        self.arranque_abierto = false;
        self.fallo = None;
        self.nivel = 0;
    }

    /// Vuelve a identificar la misma tarjeta (tras errores o al despertar).
    /// Con la misma CID las unidades siguen; si no, se cambian.
    pub fn retomar(&mut self, diario: &mut Diario, n: &mut Novedades) -> bool {
        let antes = self.tarjeta.as_ref().map(|t| (t.cid_crudo, self.partes.clone(), self.arranque_abierto));
        let puerto = self.puerto.clone();
        let mut guarda = puerto.tomar();
        let a = guarda.anfitrion.as_mut();
        a.reposar(false);
        let numero = self.numero;
        let resultado = identificar(a, self.nivel, |linea| diario.anotar(format!("ranura {}: {}", numero, linea)));
        drop(guarda);
        self.dormida = false;
        self.cola_activa = false;
        self.errores_de_senal = 0;
        match (resultado, antes) {
            (Ok((Cosa::Memoria(mut t), nivel)), Some((cid, partes, abierto))) if t.cid_crudo == cid => {
                t.cola = t.cola.min(32);
                self.nivel = nivel;
                self.tarjeta = Some(t);
                self.partes = partes;
                self.arranque_abierto = abierto;
                self.anunciar_todas(false, n);
                true
            }
            (resultado, _) => {
                let motivo = match resultado {
                    Err(f) => f.texto,
                    Ok(_) => String::from("hay otra tarjeta en la ranura"),
                };
                diario.avisar(format!("ranura {}: no se recuperó la tarjeta: {}", numero, motivo));
                self.soltar(&motivo, n);
                false
            }
        }
    }

    /// Antes de una orden: el reloj encendido y la eMMC despierta.
    fn despertar(&mut self, a: &mut dyn Anfitrion) -> Result<(), Fallo> {
        a.reposar(false);
        if self.dormida
            && let Some(t) = &self.tarjeta
        {
            p::orden_r1b(a, p::MMC_DORMIR, u32::from(t.rca) << 16, 1000).map_err(fallo)?;
            p::orden_r1b(a, p::ELEGIR, u32::from(t.rca) << 16, 1000).map_err(fallo)?;
            self.dormida = false;
        }
        Ok(())
    }

    /// Duerme la eMMC (CMD7 a ninguna y CMD5).
    pub fn dormir(&mut self) -> Result<(), Fallo> {
        let puerto = self.puerto.clone();
        let mut guarda = puerto.tomar();
        let a = guarda.anfitrion.as_mut();
        if let Some(t) = self.tarjeta.as_mut()
            && t.familia == Familia::Mmc
            && !self.dormida
        {
            mmc::vaciar(a, t)?;
            p::orden(a, p::ELEGIR, 0, Formato::Nada).map_err(fallo)?;
            p::orden_r1b(a, p::MMC_DORMIR, (u32::from(t.rca) << 16) | (1 << 15), 1000).map_err(fallo)?;
            self.dormida = true;
        }
        a.reposar(true);
        Ok(())
    }

    /// Ejecuta una orden suelta, entera. La ranura no tiene la cola activa.
    pub fn ejecutar(&mut self, parte: Particion, sectores_parte: u64, orden: &mut Orden, diario: &mut Diario, n: &mut Novedades) -> Result<Respuesta, FalloOrden> {
        self.contadores.ordenes += 1;
        let resultado = self.ejecutar_una(parte, sectores_parte, orden, diario, n);
        if resultado.is_err() {
            self.contadores.errores += 1;
        }
        self.ultima_actividad = Instante::ahora();
        resultado
    }

    fn ejecutar_una(&mut self, parte: Particion, total: u64, orden: &mut Orden, diario: &mut Diario, n: &mut Novedades) -> Result<Respuesta, FalloOrden> {
        let Some(t) = &self.tarjeta else {
            return Err(FalloOrden::nuevo(ClaseFallo::SinMedio, "no hay tarjeta"));
        };
        if t.bloqueada {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, "la tarjeta tiene clave"));
        }
        if parte == Particion::Rpmb && !matches!(orden.que, Que::Cruda(_)) {
            return Err(FalloOrden::no_soportado("en la RPMB, otra cosa que tramas autenticadas"));
        }
        let rango = |lba: u64, sectores: u64| -> Result<(), FalloOrden> {
            if lba.checked_add(sectores).is_none_or(|fin| fin > total) {
                return Err(FalloOrden::nuevo(ClaseFallo::FueraDeRango, format!("{} sectores desde {} en una unidad de {}", sectores, lba, total)));
            }
            Ok(())
        };
        let solo_lectura = t.solo_lectura
            || self.seguro
            || (matches!(parte, Particion::Arranque1 | Particion::Arranque2) && (!self.arranque_abierto || mmc::arranque_protegido(t)));
        let escribe = matches!(orden.que, Que::Escribir { .. } | Que::Descartar(_) | Que::Ceros { .. });
        if escribe && solo_lectura {
            return Err(FalloOrden::nuevo(ClaseFallo::SoloLectura, "la unidad está protegida contra escritura"));
        }

        match orden.que.clone() {
            Que::Leer { lba, sectores } => {
                rango(lba, u64::from(sectores))?;
                self.mover(parte, lba, sectores, false, false, &mut orden.datos, orden.plazo_ms, diario, n)?;
                Ok(Respuesta::Movidos(u64::from(sectores) * 512))
            }
            Que::Escribir { lba, sectores, fua } => {
                rango(lba, u64::from(sectores))?;
                self.mover(parte, lba, sectores, true, fua, &mut orden.datos, orden.plazo_ms, diario, n)?;
                Ok(Respuesta::Movidos(u64::from(sectores) * 512))
            }
            Que::Vaciar => {
                self.con_tarjeta(parte, |a, t| match t.familia {
                    Familia::Mmc => mmc::vaciar(a, t),
                    Familia::Sd => sd::vaciar(a, t),
                })?;
                Ok(Respuesta::Nada)
            }
            Que::Descartar(rangos) => {
                for r in &rangos {
                    rango(r.lba, r.sectores)?;
                }
                self.borrar(parte, &rangos, false)?;
                Ok(Respuesta::Nada)
            }
            Que::Ceros { lba, sectores, .. } => {
                rango(lba, u64::from(sectores))?;
                self.borrar(parte, &[Rango { lba, sectores: u64::from(sectores) }], true)?;
                Ok(Respuesta::Nada)
            }
            Que::Salud => Ok(Respuesta::Salud(Box::new(self.salud(parte)?))),
            Que::Cruda(Cruda::Scsi { cdb, .. }) => self.cruda(parte, &cdb, &mut orden.datos, orden.plazo_ms),
            Que::Cruda(_) => Err(FalloOrden::no_soportado("órdenes crudas que no sean SCSI (SECURITY PROTOCOL y SANITIZE)")),
            Que::Medio(m) => self.medio(parte, m, n),
        }
    }

    /// Con la ranura despierta y en la partición `parte`.
    fn con_tarjeta<T>(&mut self, parte: Particion, hacer: impl FnOnce(&mut dyn Anfitrion, &mut Tarjeta) -> Result<T, Fallo>) -> Result<T, FalloOrden> {
        let puerto = self.puerto.clone();
        let mut guarda = puerto.tomar();
        let a = guarda.anfitrion.as_mut();
        self.despertar(a)?;
        let Some(t) = self.tarjeta.as_mut() else {
            return Err(FalloOrden::nuevo(ClaseFallo::SinMedio, "no hay tarjeta"));
        };
        if t.familia == Familia::Mmc {
            mmc::elegir_particion(a, t, parte)?;
        }
        Ok(hacer(a, t)?)
    }

    /// Lee o escribe, con reintentos y bajando la velocidad si el bus falla.
    #[allow(clippy::too_many_arguments)]
    fn mover(
        &mut self,
        parte: Particion,
        lba: u64,
        sectores: u32,
        escribe: bool,
        fua: bool,
        datos: &mut Datos,
        plazo_ms: u32,
        diario: &mut Diario,
        n: &mut Novedades,
    ) -> Result<(), FalloOrden> {
        if sectores == 0 {
            return Ok(());
        }
        let bytes = (sectores as usize).checked_mul(512).ok_or_else(|| invalida(format!("{} sectores", sectores)))?;
        if datos.largo() < bytes {
            return Err(invalida(format!("{} bytes de datos para {} sectores", datos.largo(), sectores)));
        }
        let maximo = self.cap.bloques.max(1);
        let plazo = if plazo_ms == 0 { PLAZO_DATOS_MS } else { plazo_ms.min(PLAZO_DATOS_MS) };
        let mut intento = 1;
        loop {
            let resultado = self.una_vez(parte, lba, sectores, escribe, datos, maximo, plazo);
            let error = match resultado {
                Ok(()) => break,
                Err(e) => e,
            };
            diario.anotar(format!(
                "ranura {}: {} {} sectores en {} (intento {}): {}",
                self.numero,
                if escribe { "escribir" } else { "leer" },
                sectores,
                lba,
                intento,
                error.texto
            ));
            if !self.presente() {
                return Err(FalloOrden::nuevo(ClaseFallo::Ausente, format!("la tarjeta salió: {}", error.texto)));
            }
            if intento >= INTENTOS || !error.pasajero() {
                return Err(de_bus(error, Some(lba)));
            }
            intento += 1;
            self.contadores.reintentos += 1;
            if error.de_senal() {
                self.errores_de_senal += 1;
            }
            let recuperada = self.recuperar();
            if recuperada.is_err() || self.errores_de_senal >= ERRORES_PARA_BAJAR {
                if let Err(e) = &recuperada {
                    diario.anotar(format!("ranura {}: {}", self.numero, e));
                }
                if self.errores_de_senal >= ERRORES_PARA_BAJAR && self.nivel < NIVEL_MINIMO {
                    self.nivel += 1;
                    diario.avisar(format!("ranura {}: demasiados errores de señal; se baja la velocidad (nivel {})", self.numero, self.nivel));
                }
                self.contadores.recuperaciones += 1;
                if !self.retomar(diario, n) {
                    return Err(FalloOrden::nuevo(ClaseFallo::Ausente, format!("la tarjeta no se recuperó tras: {}", error.texto)));
                }
            }
        }
        self.errores_de_senal = 0;
        if escribe {
            self.contadores.sectores_escritos += u64::from(sectores);
            if fua {
                // Sin cola no hay escritura forzada: se vacía la caché.
                self.con_tarjeta(parte, |a, t| match t.familia {
                    Familia::Mmc => mmc::vaciar(a, t),
                    Familia::Sd => sd::vaciar(a, t),
                })?;
            }
        } else {
            self.contadores.sectores_leidos += u64::from(sectores);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn una_vez(&mut self, parte: Particion, lba: u64, sectores: u32, escribe: bool, datos: &mut Datos, maximo: u32, plazo: u32) -> Result<(), ErrorBus> {
        let puerto = self.puerto.clone();
        let mut guarda = puerto.tomar();
        let a = guarda.anfitrion.as_mut();
        let interno = |f: Fallo| ErrorBus::nuevo(crate::anfitrion::Clase::Anfitrion, f.texto);
        self.despertar(a).map_err(interno)?;
        let Some(t) = self.tarjeta.as_mut() else {
            return Err(ErrorBus::nuevo(crate::anfitrion::Clase::SinTarjeta, "no hay tarjeta"));
        };
        if t.familia == Familia::Mmc {
            mmc::elegir_particion(a, t, parte).map_err(interno)?;
        }
        let mut hecho = 0u32;
        while hecho < sectores {
            let trozo = (sectores - hecho).min(maximo);
            let desde = hecho as usize * 512;
            let hasta = desde + trozo as usize * 512;
            let donde = lba + u64::from(hecho);
            match datos {
                Datos::Dma(tramos) => {
                    // El servicio respeta los límites: si no cabe en una orden,
                    // los tramos se cortan aquí.
                    let todos = recortar_tramos(tramos, hasta).ok_or_else(|| interno(Fallo::protocolo("los tramos no cubren la orden")))?;
                    let trozos = saltar_tramos(&todos, desde);
                    let carga = if escribe { Carga::EscribirDma(&trozos) } else { Carga::LeerDma(&trozos) };
                    t.transferir(a, donde, trozo, carga, plazo)?;
                }
                Datos::Bytes(b) => {
                    let Some(parte_b) = b.get_mut(desde..hasta) else {
                        return Err(interno(Fallo::protocolo("los datos no cubren la orden")));
                    };
                    let carga = if escribe { Carga::Escribir(parte_b) } else { Carga::Leer(parte_b) };
                    t.transferir(a, donde, trozo, carga, plazo)?;
                }
                Datos::Ninguno => return Err(interno(Fallo::protocolo("una orden de datos sin datos"))),
            }
            hecho += trozo;
        }
        Ok(())
    }

    fn recuperar(&mut self) -> Result<u32, String> {
        let puerto = self.puerto.clone();
        let mut guarda = puerto.tomar();
        match &self.tarjeta {
            Some(t) => t.recuperar(guarda.anfitrion.as_mut()),
            None => Err(String::from("no hay tarjeta")),
        }
    }

    pub fn presente(&self) -> bool {
        self.puerto.tomar().anfitrion.presente()
    }

    fn borrar(&mut self, parte: Particion, rangos: &[Rango], a_ceros: bool) -> Result<(), FalloOrden> {
        let Some(t) = &self.tarjeta else {
            return Err(FalloOrden::nuevo(ClaseFallo::SinMedio, "no hay tarjeta"));
        };
        if !unidades::borra(t) {
            return Err(FalloOrden::no_soportado("borrar en esta tarjeta"));
        }
        let b = unidades::borrado(t);
        let argumento = if a_ceros {
            b.ceros.ok_or_else(|| FalloOrden::no_soportado("escribir ceros sin los datos en esta tarjeta"))?
        } else {
            b.argumento
        };
        let grupos = b.por_grupos && !a_ceros;
        let grano = u64::from(t.borrado.max(1));
        for r in rangos {
            let (mut desde, fin) = (r.lba, r.lba.saturating_add(r.sectores));
            let mut hasta = fin;
            if grupos {
                // Descartar es un consejo: lo que no llena un grupo se queda.
                desde = desde.div_ceil(grano).saturating_mul(grano);
                hasta = hasta / grano * grano;
            }
            while desde < hasta {
                let n = (hasta - desde).min(unidades::SECTORES_POR_BORRADO);
                self.con_tarjeta(parte, |a, t| {
                    let plazo = match t.familia {
                        Familia::Mmc => mmc::plazo_borrado(t, argumento, n),
                        Familia::Sd => plazo_borrado_sd(t, n),
                    };
                    t.borrar(a, desde, n, argumento, plazo).map_err(fallo)
                })
                .map_err(|e| e.en_lba(Some(desde)))?;
                desde += n;
            }
        }
        Ok(())
    }

    fn salud(&mut self, parte: Particion) -> Result<Salud, FalloOrden> {
        let fresco = self.con_tarjeta(parte, |a, t| {
            if t.familia != Familia::Mmc || t.ext_csd.as_ref().is_none_or(|e| e[ext::REV] < 7) {
                return Err(Fallo::no_soportado("el estado de salud en esta tarjeta"));
            }
            mmc::leer_ext_csd(a)
        })?;
        let (previo, vida_a, vida_b) = (fresco[ext::PRE_EOL_INFO], fresco[ext::DEVICE_LIFE_TIME_A], fresco[ext::DEVICE_LIFE_TIME_B]);
        let mut s = Salud::default();
        // 1 a 10: decenas de porciento usadas; 11: pasó su vida estimada.
        let peor = vida_a.max(vida_b);
        if (1..=11).contains(&peor) {
            s.desgaste = Some(peor.saturating_mul(10).min(100));
        }
        s.bien = (previo != 0).then_some(previo < 3 && peor < 11);
        match previo {
            2 => s.avisos.push("quedan pocos bloques de reserva (80 % usados)".into()),
            3 => s.avisos.push("los bloques de reserva están por agotarse".into()),
            _ => {}
        }
        if peor == 11 {
            s.avisos.push("superó la vida estimada por el fabricante".into());
        }
        s.otros.push(("vida usada, memoria A".into(), format!("{:#04x}", vida_a)));
        s.otros.push(("vida usada, memoria B".into(), format!("{:#04x}", vida_b)));
        s.otros.push(("mantenimiento pendiente (BKOPS_STATUS)".into(), format!("{}", fresco[ext::BKOPS_STATUS])));
        s.otros.push(("caché".into(), format!("{} KiB", entero(&fresco, ext::CACHE_SIZE, 4) / 8)));
        Ok(s)
    }

    /// `SECURITY PROTOCOL` a la RPMB y `SANITIZE` a la zona de usuario.
    fn cruda(&mut self, parte: Particion, cdb: &[u8], datos: &mut Datos, plazo_ms: u32) -> Result<Respuesta, FalloOrden> {
        let plazo = if plazo_ms == 0 { PLAZO_DATOS_MS } else { plazo_ms };
        let hecho = |movidos: u64| Respuesta::Cruda {
            respuesta: RespuestaCruda::Scsi { estado: 0, sentido: Vec::new(), resto: 0 },
            movidos,
        };
        match cdb.first() {
            // SANITIZE, acción BLOCK ERASE.
            Some(0x48) if parte == Particion::Usuario => {
                if cdb.get(1).map(|b| b & 0x1F) != Some(0x02) {
                    return Err(FalloOrden::no_soportado("otro saneado que borrar los bloques"));
                }
                if self.seguro {
                    return Err(FalloOrden::nuevo(ClaseFallo::SoloLectura, "la unidad está protegida contra escritura"));
                }
                self.con_tarjeta(parte, |a, t| mmc::sanear(a, t))?;
                Ok(hecho(0))
            }
            Some(&operacion @ (0xA2 | 0xB5)) if parte == Particion::Rpmb => {
                if cdb.len() < 12 || cdb[1] != 0xEC {
                    return Err(invalida(String::from("SECURITY PROTOCOL: la RPMB usa el protocolo 0xEC en un CDB de 12 bytes")));
                }
                let mut largo = u64::from(u32::from_be_bytes([cdb[6], cdb[7], cdb[8], cdb[9]]));
                if cdb[4] & 0x80 != 0 {
                    largo = largo.saturating_mul(512);
                }
                if largo == 0 || largo % 512 != 0 || largo > datos.largo() as u64 || largo / 512 > u64::from(self.cap.bloques.min(0xFFFF)) {
                    return Err(invalida(format!("SECURITY PROTOCOL de {} bytes: tienen que ser tramas enteras de 512", largo)));
                }
                let bloques = (largo / 512) as u32;
                let escribe = operacion == 0xB5;
                // Programar la clave y escribir datos exigen escritura fiable: lo
                // dice el bit 7 del byte alto de «protocol specific».
                let fiable = escribe && cdb[2] & 0x80 != 0;
                self.con_tarjeta(parte, |a, t| transferir_rpmb(a, t, bloques, escribe, fiable, datos, plazo))?;
                Ok(hecho(largo))
            }
            _ => Err(FalloOrden::no_soportado("esta orden SCSI en una tarjeta")),
        }
    }

    fn medio(&mut self, parte: Particion, medio: Medio, n: &mut Novedades) -> Result<Respuesta, FalloOrden> {
        match medio {
            Medio::Bloquear(si) => {
                if !matches!(parte, Particion::Arranque1 | Particion::Arranque2) {
                    return Err(FalloOrden::no_soportado("bloquear una tarjeta que se saca con la mano"));
                }
                if !si && self.tarjeta.as_ref().is_some_and(mmc::arranque_protegido) {
                    return Err(FalloOrden::nuevo(ClaseFallo::SoloLectura, "la eMMC la tiene protegida por dentro"));
                }
                self.arranque_abierto = !si;
                for &(p, sectores) in &self.partes {
                    if matches!(p, Particion::Arranque1 | Particion::Arranque2) {
                        self.anunciar(p, sectores, false, n);
                    }
                }
                Ok(Respuesta::Nada)
            }
            Medio::Expulsar => {
                if !self.cap.extraible {
                    return Err(FalloOrden::no_soportado("expulsar una eMMC soldada"));
                }
                self.apagar_tarjeta()?;
                self.soltar("expulsada", n);
                self.expulsada = true;
                Ok(Respuesta::Nada)
            }
            Medio::Cargar => {
                self.expulsada = false;
                self.fallo = None;
                Ok(Respuesta::Nada)
            }
        }
    }

    /// Vacía la caché y avisa a la tarjeta antes de quitarle la alimentación.
    pub fn apagar_tarjeta(&mut self) -> Result<(), FalloOrden> {
        if self.tarjeta.is_none() {
            return Ok(());
        }
        let dormida = self.dormida;
        let r = self.con_tarjeta(Particion::Usuario, |a, t| match t.familia {
            Familia::Mmc => {
                mmc::vaciar(a, t)?;
                mmc::apagar(a, t)
            }
            Familia::Sd => {
                sd::vaciar(a, t)?;
                sd::avisar_apagado(a, t)
            }
        });
        if dormida {
            self.dormida = false;
        }
        r
    }

    /// Cambios de la ranura: salió, entró o la cambiaron.
    pub fn mirar(&mut self, cambio: bool, diario: &mut Diario, n: &mut Novedades) {
        let presente = self.presente();
        if !presente {
            if self.ocupada() || self.fallo.is_some() {
                diario.anotar(format!("ranura {}: la tarjeta salió", self.numero));
                self.soltar("se sacó la tarjeta", n);
            }
            self.expulsada = false;
            return;
        }
        if self.expulsada || self.fallo.is_some() {
            return;
        }
        if cambio && (self.tarjeta.is_some() || !self.sdio.is_empty()) {
            // Puede ser otra: si la de antes no contesta, se suelta.
            let responde = self.cola_activa || self.tarjeta.is_none() || self.recuperar().is_ok();
            if !responde {
                self.soltar("se cambió la tarjeta", n);
            }
        }
        if !self.ocupada() {
            espera::pausa_ms(20);
            self.tomar(diario, n);
        }
    }

    /// Mantenimiento de fondo y ahorro cuando lleva un rato sin trabajo.
    pub fn reposar(&mut self, ahorra: bool, diario: &mut Diario) {
        if self.tarjeta.is_none() || self.cola_activa && self.en_cola.iter().any(Option::is_some) {
            return;
        }
        if self.ultima_actividad.transcurrido() < Duracion::desde_s(1) {
            return;
        }
        if !self.cola_activa && self.ultimo_mantenimiento.transcurrido() > Duracion::desde_s(60) {
            self.ultimo_mantenimiento = Instante::ahora();
            match self.con_tarjeta(Particion::Usuario, |a, t| match t.familia {
                Familia::Mmc => mmc::mantenimiento(a, t),
                Familia::Sd => Ok(false),
            }) {
                Ok(true) => diario.anotar(format!("ranura {}: la eMMC hizo su mantenimiento urgente", self.numero)),
                Ok(false) => {}
                Err(e) => diario.anotar(format!("ranura {}: mantenimiento: {}", self.numero, e)),
            }
        }
        if ahorra && !self.cola_activa {
            self.puerto.tomar().anfitrion.reposar(true);
        }
    }
}

/// Tramos sin los primeros `desde` bytes.
fn saltar_tramos(tramos: &[Tramo], desde: usize) -> Vec<Tramo> {
    let mut saltar = desde;
    let mut v = Vec::new();
    for t in tramos {
        if saltar >= t.largo {
            saltar -= t.largo;
            continue;
        }
        v.push(Tramo { bus: t.bus + saltar as u64, largo: t.largo - saltar });
        saltar = 0;
    }
    v
}

/// Plazo de un borrado de SD según su estado, o generoso si no lo dice.
fn plazo_borrado_sd(t: &Tarjeta, sectores: u64) -> u32 {
    let Some(e) = t.estado_sd else {
        return 60_000;
    };
    if e.au == 0 || e.au_borrado == 0 || e.plazo_borrado == 0 {
        return 60_000;
    }
    let unidades = sectores.div_ceil(u64::from(e.au)).saturating_add(1);
    let ms = u64::from(e.plazo_borrado)
        .saturating_mul(1000)
        .saturating_mul(unidades)
        .div_ceil(u64::from(e.au_borrado))
        .saturating_add(u64::from(e.desfase_borrado) * 1000);
    u32::try_from(ms.clamp(1000, 600_000)).unwrap_or(600_000)
}

/// Tramas de RPMB: CMD23 (con escritura fiable si toca) y CMD25 o CMD18.
fn transferir_rpmb(a: &mut dyn Anfitrion, t: &Tarjeta, bloques: u32, escribe: bool, fiable: bool, datos: &mut Datos, plazo_ms: u32) -> Result<(), Fallo> {
    let cuenta = bloques | if fiable { 1 << 31 } else { 0 };
    p::orden_r1(a, p::CUENTA, cuenta).map_err(fallo)?;
    let bytes = bloques as usize * 512;
    let tramos;
    let carga = match datos {
        Datos::Dma(d) => {
            tramos = recortar_tramos(d, bytes).ok_or_else(|| Fallo::protocolo("los tramos no cubren las tramas"))?;
            if escribe { Carga::EscribirDma(&tramos) } else { Carga::LeerDma(&tramos) }
        }
        Datos::Bytes(b) => {
            let parte = b.get_mut(..bytes).ok_or_else(|| Fallo::protocolo("los datos no cubren las tramas"))?;
            if escribe { Carga::Escribir(parte) } else { Carga::Leer(parte) }
        }
        Datos::Ninguno => return Err(Fallo::protocolo("SECURITY PROTOCOL sin datos")),
    };
    let indice = if escribe { p::ESCRIBIR_VARIOS } else { p::LEER_VARIOS };
    let comando = Comando { indice, argumento: 0, formato: Formato::R1, bloque: 512, bloques, detener: false, plazo_ms };
    let r = a.ejecutar(&comando, carga).map_err(fallo)?;
    p::revisar_r1(indice, r[0]).map_err(fallo)?;
    if escribe {
        p::esperar_listo(a, t.rca, plazo_ms).map_err(fallo)?;
    }
    Ok(())
}
