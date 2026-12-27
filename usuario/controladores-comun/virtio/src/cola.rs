//! Una cola de virtio, dividida (virtio 1.3, 2.7) o empacada (2.8), según lo
//! acordado. El controlador pone cadenas de trozos con una ficha suya y la
//! recibe de vuelta cuando el aparato termina.
//!
//! La dividida se arma siempre con la disposición antigua (2.7.2: descriptores,
//! disponibles, relleno hasta una página y usados), que sirve igual para los
//! aparatos modernos.
//!
//! Lo que escribe el aparato no se cree: un identificador fuera de rango o que
//! no estaba pendiente deja la cola rota (`rota`), y hay que reiniciar.

use alloc::format;
use alloc::vec::Vec;

use controlador::avisos::Avisos;
use controlador::buses::virtio::{AparatoVirtio, ColaVirtio};
use controlador::pci::Coherente;
use controlador::pci::dma::{Dma, barrera, publicar, recoger};
use controlador::{Causa, Fallo};

use crate::f;

/// Un trozo seguido en el bus. Los que escribe el aparato van al final de la
/// cadena.
#[derive(Clone, Copy, Debug)]
pub struct Trozo {
    pub bus: u64,
    pub largo: u32,
    /// El aparato escribe en él (si no, solo lo lee).
    pub escribe: bool,
}

/// Una cadena que el aparato ya usó.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usado {
    pub ficha: u32,
    /// Bytes que escribió, según él.
    pub largo: u32,
}

const SIGUE: u16 = 1;
const ESCRIBE: u16 = 2;
const INDIRECTO: u16 = 4;
const DISPONIBLE: u16 = 1 << 7;
const GASTADO: u16 = 1 << 15;
const PAGINA: usize = 4096;
/// Entradas de la tabla indirecta de cada descriptor.
const INDIRECTAS: usize = 20;
/// Con colas más largas no se usan tablas indirectas (ocuparían demasiado).
const MAX_CON_INDIRECTAS: u16 = 1024;
/// Banderas de supresión de la cola empacada.
const SUCESOS_SI: u16 = 0;
const SUCESOS_NO: u16 = 1;
const SUCESOS_EN_UNO: u16 = 2;

#[derive(Clone, Copy)]
struct Pendiente {
    ficha: u32,
    descriptores: u16,
}

pub struct Cola {
    numero: u16,
    n: u16,
    empacada: bool,
    con_sucesos: bool,
    memoria: Coherente,
    indirectas: Option<Coherente>,
    pendientes: Vec<Option<Pendiente>>,
    libres: u16,
    rota: bool,
    // Dividida: lista de descriptores libres (copia propia) e índices.
    siguiente: Vec<u16>,
    primero_libre: u16,
    disponible: u16,
    visto: u16,
    avisado: u16,
    // Empacada: identificadores libres, posiciones y vueltas.
    identificadores: Vec<u16>,
    posicion: u16,
    vuelta: bool,
    posicion_usados: u16,
    vuelta_usados: bool,
    anadidos: u16,
}

/// `vring_need_event` (virtio 1.3, 2.7.10).
fn pidio_aviso(suceso: u16, nuevo: u16, viejo: u16) -> bool {
    nuevo.wrapping_sub(suceso).wrapping_sub(1) < nuevo.wrapping_sub(viejo)
}

impl Cola {
    /// Reserva la cola `numero` con lo acordado en `caracteristicas`, de unas
    /// `deseado` entradas. Un aparato antiguo usa las que diga él.
    pub fn crear(aparato: &dyn AparatoVirtio, dma: &Dma, numero: u16, caracteristicas: u64, deseado: u16) -> Result<Cola, Fallo> {
        let maximo = aparato.largo_maximo(numero)?;
        if maximo == 0 {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("el aparato virtio no tiene la cola {}", numero)));
        }
        let antiguo = caracteristicas & f::VERSION_1 == 0;
        let empacada = caracteristicas & f::EMPACADA != 0;
        let mut n = if antiguo { maximo } else { maximo.min(deseado.max(2)) };
        if !empacada {
            if antiguo && !n.is_power_of_two() {
                return Err(Fallo::protocolo(&format!("la cola {} mide {}, que no es potencia de 2", numero, n)));
            }
            // La mayor potencia de 2 que no pasa de `n`.
            n = 1 << (15 - n.leading_zeros() as u16);
        }
        if n > 32768 {
            return Err(Fallo::protocolo(&format!("la cola {} dice medir {}", numero, n)));
        }
        let cuantos = usize::from(n);
        let largo = if empacada {
            16 * cuantos + 8
        } else {
            usados_en(n) + (6 + 8 * cuantos).next_multiple_of(PAGINA)
        };
        let memoria = dma.coherente(largo)?;
        let indirectas = if caracteristicas & f::INDIRECTOS != 0 && n <= MAX_CON_INDIRECTAS {
            Some(dma.coherente(cuantos * INDIRECTAS * 16)?)
        } else {
            None
        };
        let mut cola = Cola {
            numero,
            n,
            empacada,
            con_sucesos: caracteristicas & f::INDICE_DE_SUCESO != 0,
            memoria,
            indirectas,
            pendientes: reservar(cuantos, |_| None)?,
            libres: n,
            rota: false,
            siguiente: reservar(cuantos, |i| i as u16 + 1)?,
            primero_libre: 0,
            disponible: 0,
            visto: 0,
            avisado: 0,
            identificadores: reservar(cuantos, |i| (cuantos - 1 - i) as u16)?,
            posicion: 0,
            vuelta: true,
            posicion_usados: 0,
            vuelta_usados: true,
            anadidos: 0,
        };
        cola.vaciar()?;
        Ok(cola)
    }

    pub fn numero(&self) -> u16 {
        self.numero
    }

    /// Entradas de la cola.
    pub fn tamano(&self) -> u16 {
        self.n
    }

    /// Descriptores sin usar.
    pub fn libres(&self) -> u16 {
        self.libres
    }

    /// Cadenas puestas que el aparato todavía no devolvió.
    pub fn en_vuelo(&self) -> usize {
        self.pendientes.iter().filter(|p| p.is_some()).count()
    }

    /// El aparato escribió algo imposible: hay que reiniciarlo.
    pub fn rota(&self) -> bool {
        self.rota
    }

    /// Entrega la cola al aparato; sus interrupciones llegan como `aviso`.
    pub fn activar(&self, aparato: &dyn AparatoVirtio, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let base = self.memoria.bus();
        let cuantos = usize::from(self.n);
        let (disponibles, usados) = if self.empacada {
            (base + 16 * cuantos as u64, base + 16 * cuantos as u64 + 4)
        } else {
            (base + 16 * cuantos as u64, base + usados_en(self.n) as u64)
        };
        aparato.activar_cola(self.numero, ColaVirtio { cantidad: self.n, descriptores: base, disponibles, usados }, avisos, aviso)
    }

    /// Deja la cola como recién creada y devuelve las fichas que estaban
    /// pendientes, para que se suelten sus búferes. El aparato ya no puede
    /// estar usándola (reiniciado entero, o la cola reiniciada).
    pub fn vaciar(&mut self) -> Result<Vec<u32>, Fallo> {
        let mut fichas = Vec::new();
        fichas.try_reserve(self.en_vuelo()).map_err(|_| Fallo::sistema("las fichas de una cola", biblioteca::Error::SinMemoria))?;
        fichas.extend(self.pendientes.iter_mut().filter_map(|p| p.take()).map(|p| p.ficha));
        self.memoria.poner_cero(0, self.memoria.largo());
        for (i, s) in self.siguiente.iter_mut().enumerate() {
            *s = i as u16 + 1;
        }
        self.identificadores.clear();
        self.identificadores.extend((0..self.n).rev());
        self.libres = self.n;
        self.rota = false;
        self.primero_libre = 0;
        self.disponible = 0;
        self.visto = 0;
        self.avisado = 0;
        self.posicion = 0;
        self.vuelta = true;
        self.posicion_usados = 0;
        self.vuelta_usados = true;
        self.anadidos = 0;
        Ok(fichas)
    }

    /// Pone una cadena y la deja disponible. No avisa: `avisar_si_hace_falta`
    /// después de poner las que se quieran.
    pub fn poner(&mut self, trozos: &[Trozo], ficha: u32) -> Result<(), Fallo> {
        if self.rota {
            return Err(Fallo::protocolo("la cola virtio está rota"));
        }
        if trozos.is_empty() || trozos.len() > usize::from(self.n) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("cadena de {} trozos en una cola de {}", trozos.len(), self.n)));
        }
        let indirecta = self.indirectas.is_some() && trozos.len() > 1 && trozos.len() <= INDIRECTAS;
        let hacen_falta = if indirecta { 1 } else { trozos.len() as u16 };
        if hacen_falta > self.libres {
            return Err(Fallo::nuevo(Causa::Lleno, "la cola virtio está llena"));
        }
        if self.empacada { self.poner_empacada(trozos, ficha, indirecta) } else { self.poner_dividida(trozos, ficha, indirecta) }
    }

    /// Escribe un descriptor de la tabla dividida o de una tabla indirecta.
    fn descriptor(memoria: &Coherente, d: usize, bus: u64, largo: u32, banderas: u16, siguiente: u16) {
        memoria.escribir::<u64>(d, bus.to_le());
        memoria.escribir::<u32>(d + 8, largo.to_le());
        memoria.escribir::<u16>(d + 12, banderas.to_le());
        memoria.escribir::<u16>(d + 14, siguiente.to_le());
    }

    fn poner_dividida(&mut self, trozos: &[Trozo], ficha: u32, indirecta: bool) -> Result<(), Fallo> {
        let cabeza = self.primero_libre;
        if cabeza >= self.n {
            self.rota = true;
            return Err(Fallo::protocolo("la lista de descriptores libres se perdió"));
        }
        if let (true, Some(tablas)) = (indirecta, &self.indirectas) {
            let tabla = usize::from(cabeza) * INDIRECTAS * 16;
            for (i, t) in trozos.iter().enumerate() {
                let sigue = if i + 1 < trozos.len() { SIGUE } else { 0 };
                let banderas = sigue | if t.escribe { ESCRIBE } else { 0 };
                Self::descriptor(tablas, tabla + 16 * i, t.bus, t.largo, banderas, if sigue != 0 { i as u16 + 1 } else { 0 });
            }
            let siguiente = self.siguiente[usize::from(cabeza)];
            let bus = tablas.bus_en(tabla);
            Self::descriptor(&self.memoria, 16 * usize::from(cabeza), bus, trozos.len() as u32 * 16, INDIRECTO, 0);
            self.primero_libre = siguiente;
        } else {
            let mut i = cabeza;
            for (k, t) in trozos.iter().enumerate() {
                let siguiente = self.siguiente.get(usize::from(i)).copied().ok_or_else(|| Fallo::protocolo("descriptor libre fuera de la cola"))?;
                let sigue = if k + 1 < trozos.len() { SIGUE } else { 0 };
                let banderas = sigue | if t.escribe { ESCRIBE } else { 0 };
                Self::descriptor(&self.memoria, 16 * usize::from(i), t.bus, t.largo, banderas, if sigue != 0 { siguiente } else { 0 });
                i = siguiente;
            }
            self.primero_libre = i;
        }
        let descriptores = if indirecta { 1 } else { trozos.len() as u16 };
        self.libres -= descriptores;
        self.pendientes[usize::from(cabeza)] = Some(Pendiente { ficha, descriptores });
        let anillo = 16 * usize::from(self.n);
        let lugar = usize::from(self.disponible % self.n);
        self.memoria.escribir::<u16>(anillo + 4 + 2 * lugar, cabeza.to_le());
        publicar();
        self.disponible = self.disponible.wrapping_add(1);
        self.memoria.escribir::<u16>(anillo + 2, self.disponible.to_le());
        Ok(())
    }

    fn banderas_de_vuelta(vuelta: bool) -> u16 {
        if vuelta { DISPONIBLE } else { GASTADO }
    }

    fn poner_empacada(&mut self, trozos: &[Trozo], ficha: u32, indirecta: bool) -> Result<(), Fallo> {
        let Some(id) = self.identificadores.pop() else {
            return Err(Fallo::nuevo(Causa::Lleno, "la cola virtio está llena"));
        };
        let cabeza = usize::from(self.posicion);
        let (mut posicion, mut vuelta) = (self.posicion, self.vuelta);
        let banderas_cabeza;
        let descriptores;
        if let (true, Some(tablas)) = (indirecta, &self.indirectas) {
            let tabla = usize::from(id) * INDIRECTAS * 16;
            for (i, t) in trozos.iter().enumerate() {
                let d = tabla + 16 * i;
                tablas.escribir::<u64>(d, t.bus.to_le());
                tablas.escribir::<u32>(d + 8, t.largo.to_le());
                tablas.escribir::<u16>(d + 12, 0);
                tablas.escribir::<u16>(d + 14, if t.escribe { ESCRIBE.to_le() } else { 0 });
            }
            self.memoria.escribir::<u64>(16 * cabeza, tablas.bus_en(tabla).to_le());
            self.memoria.escribir::<u32>(16 * cabeza + 8, (trozos.len() as u32 * 16).to_le());
            self.memoria.escribir::<u16>(16 * cabeza + 12, id.to_le());
            banderas_cabeza = INDIRECTO | Self::banderas_de_vuelta(vuelta);
            descriptores = 1;
            posicion += 1;
            if posicion == self.n {
                posicion = 0;
                vuelta = !vuelta;
            }
        } else {
            let mut primeras = 0;
            for (k, t) in trozos.iter().enumerate() {
                let d = 16 * usize::from(posicion);
                let banderas = if k + 1 < trozos.len() { SIGUE } else { 0 }
                    | if t.escribe { ESCRIBE } else { 0 }
                    | Self::banderas_de_vuelta(vuelta);
                self.memoria.escribir::<u64>(d, t.bus.to_le());
                self.memoria.escribir::<u32>(d + 8, t.largo.to_le());
                self.memoria.escribir::<u16>(d + 12, id.to_le());
                if k == 0 {
                    primeras = banderas;
                } else {
                    self.memoria.escribir::<u16>(d + 14, banderas.to_le());
                }
                posicion += 1;
                if posicion == self.n {
                    posicion = 0;
                    vuelta = !vuelta;
                }
            }
            banderas_cabeza = primeras;
            descriptores = trozos.len() as u16;
        }
        // Las banderas de la cabeza, al final: hasta entonces el aparato no ve
        // la cadena.
        publicar();
        self.memoria.escribir::<u16>(16 * cabeza + 14, banderas_cabeza.to_le());
        self.posicion = posicion;
        self.vuelta = vuelta;
        self.anadidos = self.anadidos.wrapping_add(descriptores);
        self.libres -= descriptores;
        self.pendientes[usize::from(id)] = Some(Pendiente { ficha, descriptores });
        Ok(())
    }

    fn leer16(&self, d: usize) -> u16 {
        // SEGURIDAD: cualquier contenido es un `u16`.
        u16::from_le(unsafe { self.memoria.leer::<u16>(d) })
    }

    /// Avisa al aparato de lo puesto, si lo pidió.
    pub fn avisar_si_hace_falta(&mut self, aparato: &dyn AparatoVirtio) {
        barrera();
        let cuantos = usize::from(self.n);
        let hace_falta = if self.empacada {
            let suceso = self.leer16(16 * cuantos + 4);
            let nuevo = self.posicion;
            let viejo = nuevo.wrapping_sub(self.anadidos);
            match self.leer16(16 * cuantos + 6) & 3 {
                SUCESOS_NO => false,
                SUCESOS_EN_UNO if self.con_sucesos => {
                    let mut en = suceso & 0x7FFF;
                    if (suceso >> 15 != 0) != self.vuelta {
                        en = en.wrapping_sub(self.n);
                    }
                    pidio_aviso(en, nuevo, viejo)
                }
                _ => self.anadidos != 0,
            }
        } else if self.con_sucesos {
            let suceso = self.leer16(usados_en(self.n) + 4 + 8 * cuantos);
            pidio_aviso(suceso, self.disponible, self.avisado)
        } else {
            self.disponible != self.avisado && self.leer16(usados_en(self.n)) & 1 == 0
        };
        self.avisado = self.disponible;
        self.anadidos = 0;
        if hace_falta {
            aparato.avisar(self.numero);
        }
    }

    /// Hay algo que recoger.
    pub fn hay_usados(&self) -> bool {
        if self.rota {
            return false;
        }
        if self.empacada {
            let banderas = self.leer16(16 * usize::from(self.posicion_usados) + 14);
            let (disponible, gastado) = (banderas & DISPONIBLE != 0, banderas & GASTADO != 0);
            disponible == gastado && gastado == self.vuelta_usados
        } else {
            self.leer16(usados_en(self.n) + 2) != self.visto
        }
    }

    /// La siguiente cadena que el aparato devolvió.
    pub fn usado(&mut self) -> Option<Usado> {
        if !self.hay_usados() {
            return None;
        }
        recoger();
        let (id, largo) = if self.empacada {
            let d = 16 * usize::from(self.posicion_usados);
            (u32::from(self.leer16(d + 12)), u32::from_le(self.memoria.leer32(d + 8)))
        } else {
            let d = usados_en(self.n) + 4 + 8 * usize::from(self.visto % self.n);
            (u32::from_le(self.memoria.leer32(d)), u32::from_le(self.memoria.leer32(d + 4)))
        };
        let Some(pendiente) = usize::try_from(id).ok().and_then(|i| self.pendientes.get_mut(i)).and_then(Option::take) else {
            self.rota = true;
            return None;
        };
        let id = id as u16;
        if self.empacada {
            let mut posicion = u32::from(self.posicion_usados) + u32::from(pendiente.descriptores);
            if posicion >= u32::from(self.n) {
                posicion -= u32::from(self.n);
                self.vuelta_usados = !self.vuelta_usados;
            }
            self.posicion_usados = posicion as u16;
            self.identificadores.push(id);
        } else {
            self.visto = self.visto.wrapping_add(1);
            // La cadena vuelve al principio de la lista de libres.
            let mut ultimo = id;
            for _ in 1..pendiente.descriptores {
                ultimo = self.siguiente.get(usize::from(ultimo)).copied().unwrap_or(id);
            }
            if let Some(s) = self.siguiente.get_mut(usize::from(ultimo)) {
                *s = self.primero_libre;
                self.primero_libre = id;
            }
        }
        self.libres = self.libres.saturating_add(pendiente.descriptores).min(self.n);
        Some(Usado { ficha: pendiente.ficha, largo })
    }

    /// Vuelve a pedir interrupciones. `true` si mientras tanto llegó algo, que
    /// hay que recoger antes de esperar.
    pub fn pedir_avisos(&mut self) -> bool {
        let cuantos = usize::from(self.n);
        if self.empacada {
            self.memoria.escribir::<u16>(16 * cuantos + 2, SUCESOS_SI.to_le());
        } else if self.con_sucesos {
            self.memoria.escribir::<u16>(16 * cuantos + 4 + 2 * cuantos, self.visto.to_le());
        } else {
            self.memoria.escribir::<u16>(16 * cuantos, 0);
        }
        barrera();
        self.hay_usados()
    }

    /// Pide que no interrumpa (es una sugerencia).
    pub fn callar(&mut self) {
        let cuantos = usize::from(self.n);
        if self.empacada {
            self.memoria.escribir::<u16>(16 * cuantos + 2, SUCESOS_NO.to_le());
        } else if self.con_sucesos {
            self.memoria.escribir::<u16>(16 * cuantos + 4 + 2 * cuantos, self.visto.wrapping_sub(1).to_le());
        } else {
            self.memoria.escribir::<u16>(16 * cuantos, 1u16.to_le());
        }
    }
}

/// Dónde empiezan los usados en la disposición antigua: tras los descriptores y
/// los disponibles, en la página siguiente.
fn usados_en(n: u16) -> usize {
    let cuantos = usize::from(n);
    (16 * cuantos + 6 + 2 * cuantos).next_multiple_of(PAGINA)
}

fn reservar<T>(cuantos: usize, valor: impl Fn(usize) -> T) -> Result<Vec<T>, Fallo> {
    let mut v = Vec::new();
    v.try_reserve_exact(cuantos).map_err(|_| Fallo::sistema("el estado de una cola virtio", biblioteca::Error::SinMemoria))?;
    v.extend((0..cuantos).map(valor));
    Ok(v)
}
