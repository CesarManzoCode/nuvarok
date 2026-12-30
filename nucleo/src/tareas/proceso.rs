//! Procesos: un espacio de direcciones, una tabla de manijas, un grupo y sus
//! hilos.
//!
//! Vida de un proceso:
//! - Nace sin hilos corriendo (`Proceso::nuevo`); se le crean hilos y
//!   `ProcesoIniciar` arranca el primero.
//! - Termina cuando muere su último hilo vivo o cuando alguien lo termina
//!   (`terminar`): a cada hilo vivo se le pide terminar (cada uno muere al
//!   volver a usuario o al despertar de una espera interrumpible) y el último
//!   en morir lo finaliza. Si nunca arrancó, se finaliza en el acto.
//! - Al finalizar: guarda el código de salida, deja de sostener su tabla de
//!   manijas (que se cierra entera si era el último proceso que la sostenía),
//!   suelta el mapa de puertos, los símbolos y la memoria de su espacio
//!   (`Espacio::cerrar`), sale de su grupo y activa `TERMINADO`. El objeto
//!   sigue vivo mientras haya manijas (para leer el código), ya sin memoria.
//! - Si se cierra la última manija de un proceso que nunca arrancó, se
//!   finaliza (así no quedan ciclos de manijas).
//!
//! La tabla de manijas es propia o la de otro proceso
//! (`PROCESO_MANIJAS_COMPARTIDAS`, ver `objetos::manijas`): uno que se une la
//! sostiene desde que arranca, no antes.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Error, InfoProceso, TipoObjeto, derechos, senales};

use super::grupo::Grupo;
use super::hilo::{self, Hilo};
use crate::avisos::{CanalesExcepcion, RangosReparo};
use crate::cpu::gdt::TAMANO_MAPA_PUERTOS;
use crate::memoria::{Espacio, ObjetoMemoria};
use crate::objetos::{self, Objeto, Senales, TablaManijas};
use crate::sinc::Candado;

/// Largo máximo del nombre de un proceso o de un hilo, en bytes.
pub const MAX_NOMBRE: usize = 32;

/// Derechos de una manija nueva de proceso.
const DERECHOS_PROCESO: u32 = derechos::DUPLICAR
    | derechos::TRANSFERIR
    | derechos::LEER
    | derechos::ESCRIBIR
    | derechos::ESPERAR
    | derechos::LEER_PROPIEDADES
    | derechos::ESCRIBIR_PROPIEDADES
    | derechos::ADMINISTRAR
    | derechos::DEPURAR
    | derechos::AVISAR;

/// ELF del programa registrado con `ProcesoSimbolos`, para traducir
/// direcciones a nombres al mostrar sus fallos.
#[derive(Clone)]
pub struct SimbolosPrograma {
    pub memoria: Arc<ObjetoMemoria>,
    pub desplazamiento: u64,
    pub largo: u64,
    /// Dirección donde está cargada la imagen (0 = la deduce `fallos`).
    pub base: u64,
}

/// Mapa de permisos de puertos de E/S (bit en 1 = prohibido).
pub type MapaPuertos = [u8; TAMANO_MAPA_PUERTOS];

/// Hilos del proceso y lo que se decide junto con ellos.
struct Hilos {
    lista: Vec<Arc<Hilo>>,
    /// Hilos arrancados que no murieron.
    vivos: u32,
    terminando: bool,
}

pub struct Proceso {
    id: u64,
    nombre: String,
    espacio: Arc<Espacio>,
    manijas: Arc<TablaManijas>,
    /// La tabla es de otro proceso: la sostiene desde que arranca.
    manijas_ajenas: bool,
    /// Cuenta en `TablaManijas::sostener`.
    sostiene_manijas: AtomicBool,
    grupo: Arc<Grupo>,
    senales: Senales,
    /// Proceso del núcleo (dueño de los hilos del núcleo).
    del_nucleo: bool,
    hilos: Candado<Hilos>,
    iniciado: AtomicBool,
    /// Ya cuenta en su grupo (y en `PROCESOS_VIVOS`).
    en_grupo: AtomicBool,
    terminado: AtomicBool,
    codigo: AtomicI64,
    codigo_fijado: AtomicBool,
    puertos: Candado<Option<Box<MapaPuertos>>>,
    generacion_puertos: AtomicU64,
    ssbd: AtomicBool,
    /// Protecciones de la base levantadas (`proteccion_base`). Nace en 0: no
    /// se hereda de quien lo crea.
    protecciones: AtomicU32,
    canales: CanalesExcepcion,
    reparo: RangosReparo,
    simbolos: Candado<Option<SimbolosPrograma>>,
    /// Tiempos de los hilos que ya murieron (ciclos del TSC).
    usuario_muertos: AtomicU64,
    nucleo_muertos: AtomicU64,
    huesped_muertos: AtomicU64,
}

impl Proceso {
    /// Proceso nuevo, sin hilos, en `grupo` y con el espacio `espacio`.
    pub fn nuevo(grupo: &Arc<Grupo>, nombre: &str, espacio: Arc<Espacio>) -> Result<Arc<Proceso>, Error> {
        Proceso::construir(grupo, nombre, espacio, None, false)
    }

    /// Como `nuevo`, para un `espacio` que comparte la zona anfitriona de
    /// `anfitrion`: hereda los símbolos que tenga ahora (es el mismo
    /// programa) y, con `manijas`, usa su misma tabla de manijas.
    /// `anfitrion` puede haber terminado: su zona sigue mientras la use otro
    /// proceso sin terminar, y su tabla mientras otro proceso la sostenga.
    pub fn nuevo_junto_a(
        grupo: &Arc<Grupo>,
        nombre: &str,
        espacio: Arc<Espacio>,
        anfitrion: &Proceso,
        manijas: bool,
    ) -> Result<Arc<Proceso>, Error> {
        let proceso = Proceso::construir(grupo, nombre, espacio, manijas.then(|| anfitrion.manijas.clone()), false)?;
        let simbolos = anfitrion.simbolos.lock().clone();
        let base = simbolos.as_ref().map_or(0, |s| s.base);
        *proceso.simbolos.lock() = simbolos;
        crate::medicion::muestreo::programa(proceso.id, nombre, base);
        Ok(proceso)
    }

    pub(super) fn construir(
        grupo: &Arc<Grupo>,
        nombre: &str,
        espacio: Arc<Espacio>,
        manijas_de: Option<Arc<TablaManijas>>,
        del_nucleo: bool,
    ) -> Result<Arc<Proceso>, Error> {
        let nombre = copiar_nombre(nombre)?;
        let manijas_ajenas = manijas_de.is_some();
        let proceso = Arc::new(Proceso {
            id: objetos::nuevo_id(),
            nombre,
            espacio,
            manijas: manijas_de.unwrap_or_else(|| Arc::new(TablaManijas::con_grupo(grupo.clone()))),
            manijas_ajenas,
            sostiene_manijas: AtomicBool::new(!manijas_ajenas),
            grupo: grupo.clone(),
            senales: Senales::new(0),
            del_nucleo,
            hilos: Candado::new(Hilos { lista: Vec::new(), vivos: 0, terminando: false }),
            iniciado: AtomicBool::new(false),
            en_grupo: AtomicBool::new(false),
            terminado: AtomicBool::new(false),
            codigo: AtomicI64::new(0),
            codigo_fijado: AtomicBool::new(false),
            puertos: Candado::new(None),
            generacion_puertos: AtomicU64::new(1),
            ssbd: AtomicBool::new(false),
            protecciones: AtomicU32::new(0),
            canales: CanalesExcepcion::nuevo(),
            reparo: RangosReparo::nuevo(),
            simbolos: Candado::new(None),
            usuario_muertos: AtomicU64::new(0),
            nucleo_muertos: AtomicU64::new(0),
            huesped_muertos: AtomicU64::new(0),
        });
        grupo.agregar_proceso(&proceso)?;
        proceso.en_grupo.store(true, Ordering::Release);
        PROCESOS_VIVOS.fetch_add(1, Ordering::Relaxed);
        if let Some(codigo) = grupo.codigo_si_terminado() {
            proceso.terminar(codigo);
            return Err(Error::EstadoIncorrecto);
        }
        Ok(proceso)
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn nombre(&self) -> &str {
        &self.nombre
    }

    pub fn espacio(&self) -> &Arc<Espacio> {
        &self.espacio
    }

    pub fn manijas(&self) -> &TablaManijas {
        &self.manijas
    }

    pub fn grupo(&self) -> &Arc<Grupo> {
        &self.grupo
    }

    pub fn senales(&self) -> &Senales {
        &self.senales
    }

    pub fn canales_excepcion(&self) -> &CanalesExcepcion {
        &self.canales
    }

    pub fn rangos_reparo(&self) -> &RangosReparo {
        &self.reparo
    }

    pub fn simbolos(&self) -> &Candado<Option<SimbolosPrograma>> {
        &self.simbolos
    }

    pub fn es_del_nucleo(&self) -> bool {
        self.del_nucleo
    }

    pub fn esta_terminado(&self) -> bool {
        self.terminado.load(Ordering::Acquire)
    }

    /// Indica si se pidió terminarlo (aunque sus hilos aún no murieron).
    pub fn terminando(&self) -> bool {
        self.hilos.lock().terminando
    }

    pub fn iniciado(&self) -> bool {
        self.iniciado.load(Ordering::Acquire)
    }

    /// Código de salida (válido cuando `esta_terminado`).
    pub fn codigo_salida(&self) -> i64 {
        self.codigo.load(Ordering::Acquire)
    }

    /// Copia de la lista de hilos (arrancados o no, sin los muertos).
    pub fn hilos(&self) -> Result<Vec<Arc<Hilo>>, Error> {
        let hilos = self.hilos.lock();
        let mut copia = Vec::new();
        copia.try_reserve_exact(hilos.lista.len()).map_err(|_| Error::SinMemoria)?;
        copia.extend(hilos.lista.iter().cloned());
        Ok(copia)
    }

    /// Llama a `f` con cada hilo, con la lista tomada (`f` no puede tocar la
    /// lista de hilos de este proceso ni dormir).
    pub fn para_cada_hilo(&self, mut f: impl FnMut(&Arc<Hilo>)) {
        let hilos = self.hilos.lock();
        for h in &hilos.lista {
            f(h);
        }
    }

    /// Como `hilos`, sin esperar ningún candado: si el de la lista de hilos
    /// está tomado, `DebeEsperar` (quien llama puede volver a pedirlo).
    pub fn hilos_sin_esperar(&self) -> Result<Vec<Arc<Hilo>>, Error> {
        super::copiar_sin_esperar(&self.hilos, |h| h.lista.len(), |h, copia| copia.extend(h.lista.iter().cloned()))
    }

    /// Hilos arrancados que siguen vivos.
    pub fn hilos_vivos(&self) -> u32 {
        self.hilos.lock().vivos
    }

    // --- Hilos ----------------------------------------------------------------

    /// Agrega un hilo recién creado (estado nuevo).
    pub(super) fn agregar_hilo(&self, hilo: &Arc<Hilo>) -> Result<(), Error> {
        let mut hilos = self.hilos.lock();
        if hilos.terminando || self.esta_terminado() {
            return Err(Error::EstadoIncorrecto);
        }
        hilos.lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        hilos.lista.push(hilo.clone());
        Ok(())
    }

    /// Cuenta un hilo que arranca. `primero` exige que sea el primer arranque
    /// del proceso (`ProcesoIniciar`) y lo marca iniciado.
    pub(super) fn arrancar_hilo(&self, primero: bool) -> Result<(), Error> {
        let mut hilos = self.hilos.lock();
        if hilos.terminando || self.esta_terminado() {
            return Err(Error::EstadoIncorrecto);
        }
        if primero {
            if self.iniciado.load(Ordering::Acquire) {
                return Err(Error::EstadoIncorrecto);
            }
            if self.manijas_ajenas {
                // Con la tabla ya cerrada no arranca y queda como sin iniciar.
                self.manijas.sostener()?;
                self.sostiene_manijas.store(true, Ordering::Release);
            }
            self.iniciado.store(true, Ordering::Release);
        } else if !self.iniciado.load(Ordering::Acquire) && !self.del_nucleo {
            return Err(Error::EstadoIncorrecto);
        }
        hilos.vivos += 1;
        Ok(())
    }

    /// Un hilo arrancado murió: lo quita, suma sus tiempos y, si era el
    /// último vivo, finaliza el proceso.
    pub(super) fn hilo_murio(&self, hilo: &Hilo) {
        let (usuario, nucleo, huesped) = hilo.ciclos();
        self.usuario_muertos.fetch_add(usuario, Ordering::Relaxed);
        self.nucleo_muertos.fetch_add(nucleo, Ordering::Relaxed);
        self.huesped_muertos.fetch_add(huesped, Ordering::Relaxed);
        let (ultimo, quitado) = {
            let mut hilos = self.hilos.lock();
            let posicion = hilos.lista.iter().position(|h| core::ptr::eq(Arc::as_ptr(h), hilo));
            let quitado = posicion.map(|i| hilos.lista.swap_remove(i));
            hilos.vivos -= 1;
            let ultimo = hilos.vivos == 0 && !self.del_nucleo;
            if ultimo {
                // Desde aquí no arranca otro: `finalizar` suelta la memoria.
                hilos.terminando = true;
            }
            (ultimo, quitado)
        };
        drop(quitado);
        if ultimo {
            self.finalizar();
        }
    }

    /// Quita un hilo que nunca arrancó (se cerró su última manija o el
    /// proceso terminó). Devuelve `true` si estaba.
    pub(super) fn descartar_hilo(&self, hilo: &Hilo) -> bool {
        let quitado = {
            let mut hilos = self.hilos.lock();
            let posicion = hilos.lista.iter().position(|h| core::ptr::eq(Arc::as_ptr(h), hilo));
            posicion.map(|i| hilos.lista.swap_remove(i))
        };
        quitado.is_some()
    }

    // --- Terminación ------------------------------------------------------------

    /// Pide terminar el proceso con `codigo` (gana el primer código). Cada
    /// hilo vivo muere en cuanto vuelve a usuario o despierta de una espera
    /// interrumpible; los que nunca arrancaron se descartan.
    pub fn terminar(&self, codigo: i64) {
        if !self.codigo_fijado.swap(true, Ordering::AcqRel) {
            self.codigo.store(codigo, Ordering::Release);
        }
        let mut nuevos: Vec<Arc<Hilo>> = Vec::new();
        let finalizar = {
            let mut hilos = self.hilos.lock();
            hilos.terminando = true;
            // Los hilos sin arrancar salen de la lista ahora (se sueltan fuera
            // del candado).
            let mut i = 0;
            while i < hilos.lista.len() {
                if hilos.lista[i].estado_interno() == hilo::estado::NUEVO {
                    let h = hilos.lista.swap_remove(i);
                    if nuevos.try_reserve(1).is_ok() {
                        nuevos.push(h);
                    } else {
                        // Sin memoria para posponer: se suelta aquí, lo que
                        // solo baja una cuenta (el hilo nuevo no corre).
                        h.descartado();
                        drop(h);
                    }
                    continue;
                }
                hilos.lista[i].pedir_terminar();
                i += 1;
            }
            hilos.vivos == 0
        };
        for h in nuevos {
            h.descartado();
        }
        if finalizar {
            self.finalizar();
        }
    }

    /// Finaliza el proceso (una sola vez), sin hilos vivos: ninguno vuelve a
    /// usuario ni toca memoria de usuario. Cerrar manijas y soltar el espacio
    /// toma cerrojos: corre en un hilo, con interrupciones y sin candados.
    fn finalizar(&self) {
        if self.terminado.swap(true, Ordering::AcqRel) {
            return;
        }
        if !self.codigo_fijado.swap(true, Ordering::AcqRel) {
            self.codigo.store(0, Ordering::Release);
        }
        // Hilos que quedaron sin arrancar.
        let restantes = {
            let mut hilos = self.hilos.lock();
            hilos.terminando = true;
            core::mem::take(&mut hilos.lista)
        };
        for h in &restantes {
            h.descartado();
        }
        drop(restantes);
        *self.puertos.lock() = None;
        self.generacion_puertos.fetch_add(1, Ordering::AcqRel);
        if self.sostiene_manijas.swap(false, Ordering::AcqRel) {
            self.manijas.dejar_de_sostener();
        }
        let simbolos = self.simbolos.lock().take();
        drop(simbolos);
        // Antes de `TERMINADO`: quien espera el fin ve la memoria ya libre,
        // aunque queden manijas del proceso, de sus hilos o del espacio.
        self.espacio.cerrar();
        if self.en_grupo.swap(false, Ordering::AcqRel) {
            self.grupo.quitar_proceso(self);
            PROCESOS_VIVOS.fetch_sub(1, Ordering::Relaxed);
        }
        self.senales.cambiar(0, senales::TERMINADO);
        crate::medicion::muestreo::termino(self.id);
        // Si era el dueño de una imagen de hibernación sin terminar, el núcleo
        // la cancela y descongela todo (solo despierta a un hilo).
        crate::energia::hibernacion::proceso_terminado(self.id);
    }

    // --- Protecciones de la base ----------------------------------------------------

    /// Protecciones de la base que tiene levantadas (`proteccion_base`).
    pub fn protecciones_levantadas(&self) -> u32 {
        self.protecciones.load(Ordering::Acquire)
    }

    /// Indica si tiene levantada la protección `bit`.
    pub fn levantada(&self, bit: u32) -> bool {
        self.protecciones_levantadas() & bit != 0
    }

    /// Reemplaza las protecciones levantadas y devuelve las que había. Lo que
    /// el proceso obtuvo con una (un mapeo, unos puertos) no se le quita al bajarla.
    pub fn levantar_protecciones(&self, mascara: u32) -> u32 {
        self.protecciones.swap(mascara, Ordering::AcqRel)
    }

    // --- Puertos de E/S -----------------------------------------------------------

    /// Mapa de puertos del proceso (`None` = ningún puerto).
    pub fn mapa_puertos(&self) -> &Candado<Option<Box<MapaPuertos>>> {
        &self.puertos
    }

    /// Generación del mapa (cambia con cada permiso dado o quitado).
    pub fn generacion_puertos(&self) -> u64 {
        self.generacion_puertos.load(Ordering::Acquire)
    }

    /// Permite (o prohíbe) los puertos `[primero, primero + cantidad)`. El
    /// cambio vale para cada hilo al volver a usuario; los que corren en
    /// otras CPU reciben un aviso para revisarlo enseguida.
    pub fn fijar_puertos(&self, primero: u16, cantidad: u32, permitir: bool) -> Result<(), Error> {
        let fin = u32::from(primero).checked_add(cantidad).ok_or(Error::FueraDeRango)?;
        if cantidad == 0 || fin > 65_536 {
            return Err(Error::FueraDeRango);
        }
        if self.esta_terminado() {
            return Err(Error::EstadoIncorrecto);
        }
        {
            let mut puertos = self.puertos.lock();
            if puertos.is_none() {
                if !permitir {
                    return Ok(());
                }
                // Se pide fuera del candado de puertos no hace falta: la
                // reserva no duerme.
                *puertos = Some(mapa_cerrado()?);
            }
            let mapa = puertos.as_mut().expect("tareas: el mapa de puertos se acaba de crear");
            for puerto in u32::from(primero)..fin {
                let (byte, bit) = ((puerto / 8) as usize, 1u8 << (puerto % 8));
                if permitir {
                    mapa[byte] &= !bit;
                } else {
                    mapa[byte] |= bit;
                }
            }
            if mapa.iter().all(|&b| b == 0xFF) {
                *puertos = None;
            }
        }
        self.generacion_puertos.fetch_add(1, Ordering::AcqRel);
        self.avisar_hilos_corriendo();
        Ok(())
    }

    /// Pide SSBD (sin desvío especulativo de escrituras) para los hilos del
    /// proceso. Se aplica en cada cambio a uno de sus hilos.
    pub fn fijar_ssbd(&self, activo: bool) -> Result<(), Error> {
        if !crate::cpu::caracteristicas::ssbd_disponible() {
            return Err(Error::NoSoportado);
        }
        self.ssbd.store(activo, Ordering::Release);
        self.avisar_hilos_corriendo();
        Ok(())
    }

    pub(super) fn quiere_ssbd(&self) -> bool {
        self.ssbd.load(Ordering::Acquire)
    }

    /// Hace que los hilos que corren en otras CPU pasen por la vuelta a
    /// usuario (para aplicar un cambio de puertos o de SSBD).
    fn avisar_hilos_corriendo(&self) {
        self.para_cada_hilo(|h| h.revisar_si_corre());
    }

    // --- Información ---------------------------------------------------------------

    pub fn info(&self) -> InfoProceso {
        let (mut usuario, mut nucleo, mut huesped) = (
            self.usuario_muertos.load(Ordering::Relaxed),
            self.nucleo_muertos.load(Ordering::Relaxed),
            self.huesped_muertos.load(Ordering::Relaxed),
        );
        let mut cantidad = 0u32;
        self.para_cada_hilo(|h| {
            let (u, n, g) = h.ciclos();
            usuario += u;
            nucleo += n;
            huesped += g;
            cantidad += 1;
        });
        let terminado = self.esta_terminado();
        InfoProceso {
            id: self.id,
            terminado: u32::from(terminado),
            hilos: cantidad,
            codigo_salida: if terminado { self.codigo_salida() } else { 0 },
            memoria_residente: if terminado { 0 } else { self.espacio.bytes_residentes().unwrap_or(0) },
            tiempo_usuario_ns: crate::reloj::tsc_a_ns(usuario.saturating_add(huesped)),
            tiempo_nucleo_ns: crate::reloj::tsc_a_ns(nucleo),
            fallos_pagina: self.espacio.fallos_de_pagina(),
        }
    }
}

impl Proceso {
    /// Lo mismo que `info`, pero sin esperar ningún candado (si el de la
    /// lista de hilos está tomado, `DebeEsperar`) y sin la memoria residente,
    /// que queda en 0: contarla toma los candados de las páginas de cada
    /// objeto de memoria, que pueden estar tomados mucho rato. Lo usan las
    /// estadísticas del núcleo, que no pueden trabar a nadie.
    pub fn info_sin_esperar(&self) -> Result<InfoProceso, Error> {
        let (mut usuario, mut nucleo, mut huesped) = (
            self.usuario_muertos.load(Ordering::Relaxed),
            self.nucleo_muertos.load(Ordering::Relaxed),
            self.huesped_muertos.load(Ordering::Relaxed),
        );
        let hilos = self.hilos.try_lock().ok_or(Error::DebeEsperar)?;
        let mut cantidad = 0u32;
        for h in &hilos.lista {
            let (u, n, g) = h.ciclos();
            usuario += u;
            nucleo += n;
            huesped += g;
            cantidad += 1;
        }
        drop(hilos);
        let terminado = self.esta_terminado();
        Ok(InfoProceso {
            id: self.id,
            terminado: u32::from(terminado),
            hilos: cantidad,
            codigo_salida: if terminado { self.codigo_salida() } else { 0 },
            memoria_residente: 0,
            tiempo_usuario_ns: crate::reloj::tsc_a_ns(usuario.saturating_add(huesped)),
            tiempo_nucleo_ns: crate::reloj::tsc_a_ns(nucleo),
            fallos_pagina: self.espacio.fallos_de_pagina(),
        })
    }
}

impl Objeto for Proceso {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Proceso
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn id_relacionado(&self) -> u64 {
        self.grupo.id()
    }

    fn al_cerrar_ultima_manija(&self) {
        if !self.iniciado() && !self.del_nucleo {
            self.terminar(0);
        }
    }

    fn derechos_por_defecto(&self) -> u32 {
        DERECHOS_PROCESO
    }
}

impl Drop for Proceso {
    fn drop(&mut self) {
        if self.en_grupo.swap(false, Ordering::AcqRel) {
            self.grupo.quitar_proceso(self);
            PROCESOS_VIVOS.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Copia un nombre comprobando su largo.
pub(super) fn copiar_nombre(nombre: &str) -> Result<String, Error> {
    if nombre.len() > MAX_NOMBRE {
        return Err(Error::FueraDeRango);
    }
    let mut copia = String::new();
    copia.try_reserve_exact(nombre.len()).map_err(|_| Error::SinMemoria)?;
    copia.push_str(nombre);
    Ok(copia)
}

/// Mapa de puertos con todo prohibido, reservado sin pasar por la pila.
fn mapa_cerrado() -> Result<Box<MapaPuertos>, Error> {
    let mut bytes: Vec<u8> = Vec::new();
    bytes.try_reserve_exact(TAMANO_MAPA_PUERTOS).map_err(|_| Error::SinMemoria)?;
    bytes.resize(TAMANO_MAPA_PUERTOS, 0xFF);
    bytes
        .into_boxed_slice()
        .try_into()
        .map_err(|_| Error::Interno)
}

/// Procesos que no terminaron (para `tareas::cantidad_procesos`).
pub(super) static PROCESOS_VIVOS: AtomicU32 = AtomicU32::new(0);
