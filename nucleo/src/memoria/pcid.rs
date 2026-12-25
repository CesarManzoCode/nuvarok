//! Identificadores de contexto (PCID) por espacio de direcciones (I-009, sección 4).
//!
//! Con PCID cada entrada del TLB lleva la etiqueta del espacio, y cambiar de
//! proceso no obliga a vaciarlo. Los 4095 valores útiles se reparten **por
//! CPU y con generaciones** (el principio de los ASID con generación de los
//! grandes): cada CPU entrega PCID nuevos en orden creciente; un PCID nuevo
//! nunca se usó desde el último vaciado completo, así que se carga sin vaciar.
//! Al agotarse, la CPU sube de generación, vacía todos los contextos una vez y
//! vuelve a empezar; las ranuras de la generación anterior quedan inválidas.
//! Cada CPU recuerda en `RANURAS` ranuras qué PCID dio a qué espacio; si un
//! espacio vuelve y su ranura sigue vigente, reusa su PCID con el bit 63 de CR3
//! (no vaciar).
//!
//! Invalidación diferida: cuando un espacio cambia y una CPU no lo tiene
//! cargado, en vez de mandarle una IPI se marca su ranura como vieja; al
//! volver a cargarlo recibe un PCID nuevo (limpio). El PCID 0 es de la tabla
//! maestra (`ID_NUCLEO`), que no cambia de PCID: si se marca vieja, la próxima
//! carga lo vacía.
//!
//! Sin PCID en la CPU, cada carga de CR3 vacía el TLB (salvo lo GLOBAL).
//!
//! Contrato con `tareas`: un espacio se identifica con un `id_espacio` único
//! que nunca se reutiliza (contador de 64 bits; `ID_NUCLEO` es 0). Antes de
//! `cargar_espacio` la CPU se agrega a la máscara de CPU del espacio, y se
//! quita después de cargar otro.

use core::sync::atomic::{AtomicBool, Ordering};

use super::{DirFisica, cpu_actual};
use crate::cpu::percpu::{MAX_CPUS, PorCpu};
use crate::sinc::Candado;

/// Identificador del espacio de la tabla maestra del núcleo.
pub const ID_NUCLEO: u64 = 0;

/// Ranuras por CPU (espacios recientes con PCID asignado).
const RANURAS: usize = 16;
/// Mayor PCID (12 bits; el 0 es del núcleo).
const MAX_PCID: u16 = 4095;
/// Con las tablas separadas, el bit 11 distingue el PCID de usuario del de
/// núcleo de un mismo espacio.
const PCID_USUARIO: u16 = 0x800;
/// La raíz de usuario va en la página siguiente a la del núcleo.
const RAIZ_USUARIO: u64 = 4096;
/// Bit 63 de CR3: no vaciar las entradas del PCID que se carga.
const CR3_NO_VACIAR: u64 = 1 << 63;
const CR3_DIRECCION: u64 = 0x000f_ffff_ffff_f000;
const CR3_PCID: u64 = 0xfff;
/// CR4.PCIDE.
const CR4_PCIDE: u64 = 1 << 17;

#[derive(Clone, Copy)]
struct Ranura {
    id_espacio: u64,
    pcid: u16,
    generacion: u64,
    vieja: bool,
    /// Último uso (reloj de la CPU), para reemplazar la menos usada.
    uso: u64,
}

impl Ranura {
    const VACIA: Ranura = Ranura { id_espacio: ID_NUCLEO, pcid: 0, generacion: 0, vieja: true, uso: 0 };
}

struct EstadoCpu {
    generacion: u64,
    siguiente_pcid: u16,
    ranuras: [Ranura; RANURAS],
    reloj: u64,
    /// Espacio cargado ahora en CR3.
    actual_id: u64,
    actual_raiz: u64,
    /// El PCID 0 (núcleo) tiene entradas viejas.
    nucleo_viejo: bool,
}

impl EstadoCpu {
    const fn nuevo() -> EstadoCpu {
        EstadoCpu {
            generacion: 1,
            siguiente_pcid: 1,
            ranuras: [Ranura::VACIA; RANURAS],
            reloj: 0,
            actual_id: ID_NUCLEO,
            actual_raiz: 0,
            nucleo_viejo: false,
        }
    }

    /// PCID nuevo y limpio; si se agotaron, sube la generación y vacía todos
    /// los contextos de esta CPU. Devuelve el PCID y si hubo vaciado.
    fn pcid_nuevo(&mut self) -> (u16, bool) {
        let mut vacio = false;
        let ultimo = if aislar() { PCID_USUARIO - 1 } else { MAX_PCID };
        if self.siguiente_pcid > ultimo {
            self.generacion += 1;
            self.siguiente_pcid = 1;
            super::tlb::vaciar_todos_los_contextos_local();
            self.nucleo_viejo = false;
            vacio = true;
        }
        let pcid = self.siguiente_pcid;
        self.siguiente_pcid += 1;
        (pcid, vacio)
    }

    /// PCID para `id`, si se puede cargar sin vaciar, y si hubo vaciado.
    fn elegir(&mut self, id: u64) -> (u16, bool, bool) {
        if id == ID_NUCLEO {
            let viejo = core::mem::replace(&mut self.nucleo_viejo, false);
            return (0, !viejo, viejo);
        }
        self.reloj += 1;
        let generacion = self.generacion;
        let reloj = self.reloj;
        if let Some(r) = self.ranuras.iter_mut().find(|r| r.id_espacio == id && r.generacion == generacion) {
            r.uso = reloj;
            if !r.vieja {
                return (r.pcid, true, false);
            }
        }
        let (pcid, vacio) = self.pcid_nuevo();
        let generacion = self.generacion;
        let indice = self
            .ranuras
            .iter()
            .position(|r| r.id_espacio == id && r.generacion == generacion)
            .or_else(|| self.ranuras.iter().position(|r| r.generacion != generacion))
            .unwrap_or_else(|| {
                self.ranuras
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, r)| r.uso)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        self.ranuras[indice] = Ranura { id_espacio: id, pcid, generacion, vieja: false, uso: reloj };
        (pcid, true, vacio)
    }

    fn marcar_viejo(&mut self, id: u64) {
        if id == ID_NUCLEO {
            self.nucleo_viejo = true;
            return;
        }
        let generacion = self.generacion;
        for r in self.ranuras.iter_mut().filter(|r| r.id_espacio == id && r.generacion == generacion) {
            r.vieja = true;
        }
    }
}

static ESTADOS: PorCpu<Candado<EstadoCpu>> = PorCpu([const { Candado::new(EstadoCpu::nuevo()) }; MAX_CPUS]);
static ACTIVO: AtomicBool = AtomicBool::new(false);
static DECIDIDO: AtomicBool = AtomicBool::new(false);

/// Las tablas del núcleo y de usuario van separadas (Meltdown).
fn aislar() -> bool {
    crate::cpu::mitigaciones::plan().aislar
}

/// Indica si se usan PCID.
pub fn activo() -> bool {
    ACTIVO.load(Ordering::Acquire)
}

/// Prepara PCID en la CPU actual (la de arranque decide si se usan; las demás
/// la siguen: todas son del mismo modelo). Registra la tabla cargada en CR3
/// como el espacio actual (`ID_NUCLEO`).
pub(super) fn iniciar_cpu() {
    if !DECIDIDO.swap(true, Ordering::AcqRel) {
        ACTIVO.store(super::cpu_tiene(|c| c.pcid), Ordering::Release);
    }
    let cr3 = crate::cpu::registros::leer_cr3();
    if activo() {
        assert!(cr3 & CR3_PCID == 0, "memoria: CR3 trae PCID {} antes de activar PCID", cr3 & CR3_PCID);
        let cr4 = crate::cpu::registros::leer_cr4();
        if cr4 & CR4_PCIDE == 0 {
            // SEGURIDAD: CR4.PCIDE solo se puede encender con CR3[11:0] = 0,
            // que se acaba de comprobar; el resto de CR4 se conserva.
            unsafe { crate::cpu::registros::escribir_cr4(cr4 | CR4_PCIDE) };
        }
    }
    let mut e = ESTADOS.0[cpu_actual()].lock();
    *e = EstadoCpu::nuevo();
    e.actual_raiz = cr3 & CR3_DIRECCION;
}

/// Carga en CR3 el espacio `id_espacio` con raíz `raiz` en esta CPU y
/// devuelve si hubo que vaciar el TLB (sin PCID, siempre).
pub fn cargar_espacio(raiz: DirFisica, id_espacio: u64) -> bool {
    let mut e = ESTADOS.0[cpu_actual()].lock();
    let id_anterior = e.actual_id;
    if aislar() && activo() && id_anterior != ID_NUCLEO && id_anterior != id_espacio {
        // El espacio que sale tenía pendiente vaciar su PCID de usuario, que
        // se hace al volver a usuario: ya no va a volver, así que se retira.
        if crate::cpu::percpu::fijar_cr3(0, CR3_NO_VACIAR) & CR3_NO_VACIAR == 0 {
            e.marcar_viejo(id_anterior);
        }
    }
    let (pcid, no_vaciar, vacio) = if activo() { e.elegir(id_espacio) } else { (0, false, true) };
    e.actual_id = id_espacio;
    e.actual_raiz = raiz.0;
    let valor = raiz.0 | pcid as u64 | if no_vaciar { CR3_NO_VACIAR } else { 0 };
    // SEGURIDAD: `raiz` es la raíz de una tabla viva con la mitad alta del
    // núcleo (lo garantiza su dueño), así que el núcleo sigue mapeado; el PCID
    // y el bit 63 siguen las reglas de arriba.
    unsafe { crate::cpu::registros::escribir_cr3(valor) };
    if aislar() {
        // El bit 63 solo existe con PCID. Al recargar el mismo espacio no se
        // pierde un vaciado de usuario pendiente.
        let conservar = if activo() { CR3_NO_VACIAR } else { 0 };
        let usuario = (raiz.0 + RAIZ_USUARIO) | if activo() { u64::from(pcid | PCID_USUARIO) } else { 0 };
        let nucleo = raiz.0 | u64::from(pcid) | conservar;
        let previo = crate::cpu::percpu::fijar_cr3(nucleo, usuario | conservar);
        if previo & !CR3_NO_VACIAR == usuario && previo & CR3_NO_VACIAR == 0 {
            crate::cpu::percpu::vaciar_usuario_al_volver();
        }
    }
    vacio || !no_vaciar
}

/// Espacio cargado ahora en esta CPU: raíz e identificador.
pub fn espacio_actual() -> (DirFisica, u64) {
    let e = ESTADOS.0[cpu_actual()].lock();
    (DirFisica(e.actual_raiz), e.actual_id)
}

/// En la CPU `cpu`: marca como viejas las ranuras de `espacios` (raíz e
/// identificador) que no tiene cargados, y devuelve si tiene cargado alguno
/// (hay que mandarle IPI).
pub(super) fn marcar_viejos_o_cargado(cpu: usize, espacios: &[(DirFisica, u64)]) -> bool {
    let mut e = ESTADOS.0[cpu].lock();
    let mut cargado = false;
    for &(_, id) in espacios {
        if e.actual_id == id {
            cargado = true;
        } else {
            e.marcar_viejo(id);
        }
    }
    cargado
}

/// En la CPU actual: si tiene cargado alguno de `espacios` (raíz e
/// identificador), ejecuta `vaciar` con el estado tomado (el espacio no puede
/// cambiar mientras tanto); las ranuras de los demás se marcan como viejas.
pub(super) fn en_cpu_actual(espacios: &[(DirFisica, u64)], vaciar: impl Fn()) {
    let mut e = ESTADOS.0[cpu_actual()].lock();
    for &(raiz, id) in espacios {
        if e.actual_id == id {
            assert!(
                e.actual_raiz == raiz.0,
                "memoria: el espacio {id} está cargado con raíz {:#x}, no {:?}",
                e.actual_raiz,
                raiz
            );
            vaciar();
        } else {
            e.marcar_viejo(id);
        }
    }
}
