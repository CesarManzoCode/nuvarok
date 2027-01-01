//! Caché de páginas de los archivos: los datos de cada archivo se guardan en
//! el servicio por páginas de 4096 bytes, por **volumen, nodo y página**.
//!
//! - **Lectura**: lo que está en la caché no vuelve a pedirse al formato; lo
//!   que falta se pide en una sola lectura por tramo de páginas seguidas. Si
//!   quien lee va en secuencia (cada lectura empieza donde terminó la
//!   anterior) se **anticipa** la lectura: se traen las páginas siguientes
//!   con una ventana que se duplica hasta un máximo configurable. Lo que se
//!   anticipa solo se anota (`Anticipo`): el servicio lo trae por partes
//!   después de contestar, así que nadie espera por ello ni recibe su fallo.
//! - **Escritura**: se escribe en la caché y la página queda **sucia**; no
//!   llega al formato hasta que alguien la lleva (`vaciar_nodo`: por el plazo
//!   de la escritura diferida, por exceso de sucio, por `vaciar`, al cerrar el
//!   montaje o antes de dormir). El tamaño del archivo y la hora de
//!   modificación que ve el resto del servicio son los de la caché (el
//!   formato los recibe al vaciar).
//! - **Truncar**: encoger se aplica enseguida al formato (para devolver el
//!   espacio) y descarta las páginas que quedan fuera; crecer solo mueve el
//!   tamaño de la caché (lo nuevo lee ceros) y el formato lo recibe al
//!   vaciar.
//! - **Liberación**: lo limpio menos usado se suelta cuando la caché pasa de
//!   su máximo y cuando el núcleo avisa presión de memoria. Lo sucio nunca se
//!   suelta sin escribirlo antes.
//!
//! Invariante: en la última página de un archivo, los bytes que pasan del
//! tamaño están siempre en cero, y no hay páginas enteras después del
//! tamaño. Gracias a eso crecer un archivo no necesita tocar ninguna página.
//!
//! Corre en un solo hilo (el del servicio); no usa candados.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;

use comun::archivos::{Atributos, Credencial, ErrorArchivos, Nodo, SistemaArchivos, Tiempo, TipoNodo};

use crate::marcos::{Enlaces, Lista, Marcos};
use crate::versiones::Versiones;

/// Bytes de una página de la caché (el tamaño de página del núcleo).
pub const PAGINA: usize = 4096;

/// Número de un volumen montado en el servicio.
pub type IdVolumen = u32;

type ClaveNodo = (IdVolumen, Nodo);

/// Páginas seguidas como mucho en una escritura al formato.
const PAGINAS_POR_ESCRITURA: usize = 64;

/// Cuánto espera un nodo, tras un fallo al vaciarlo, para reintentar la
/// escritura diferida (ns).
const ESPERA_TRAS_FALLO_NS: i64 = 5_000_000_000;

/// Páginas que se anticipan de una vez: lo que puede tener que esperar una
/// petición que llegue entre tanto.
const PAGINAS_POR_ANTICIPO: u64 = 32;
/// Anticipos anotados como mucho; si no caben, se olvida el más viejo.
const MAXIMO_ANTICIPOS: usize = 32;
/// Primera ventana de quien lee en secuencia.
const VENTANA_INICIAL: u32 = 4;

/// De quién es lo que hay en un marco. Los datos están en `Marcos`.
struct Pagina {
    vol: IdVolumen,
    nodo: Nodo,
    numero: u64,
    sucia: bool,
}

/// Lo que la caché sabe de un archivo.
struct EstadoNodo {
    /// Tamaño visible (el de la caché).
    tamano: u64,
    /// Tamaño que tiene el archivo en el formato.
    tamano_formato: u64,
    /// Hora de modificación que el formato todavía no recibió.
    mtime: Option<Tiempo>,
    /// Página del archivo → marco.
    paginas: BTreeMap<u64, u32>,
    sucias: BTreeSet<u64>,
    sucio_desde: Option<i64>,
    /// No reintentar la escritura diferida antes de este instante.
    reintentar_desde: i64,
    /// Quién escribió por última vez lo que falta llevar al formato: con su
    /// credencial se lleva (`SistemaArchivos::poner_credencial`).
    escritor: Option<Credencial>,
}

impl EstadoNodo {
    fn necesita_vaciar(&self) -> bool {
        !self.sucias.is_empty() || self.tamano != self.tamano_formato || self.mtime.is_some()
    }
}

/// El estado de lectura en secuencia de un archivo abierto.
#[derive(Clone, Copy, Debug, Default)]
pub struct Secuencia {
    /// Dónde empezaría la próxima lectura si fuera en secuencia.
    pub fin_esperado: u64,
    /// Páginas que se anticipan; 0 = sin anticipar.
    pub ventana: u32,
    /// La primera página que todavía no se pidió por adelantado.
    pub anticipado: u64,
}

/// Páginas `[desde, hasta]` de un archivo que conviene tener antes de que las
/// pidan.
#[derive(Clone, Copy, Debug)]
pub struct Anticipo {
    pub vol: IdVolumen,
    pub nodo: Nodo,
    pub desde: u64,
    pub hasta: u64,
    /// Quien lee va en secuencia: las va a pedir. Si no, son una suposición y
    /// solo se traen sin nada más que hacer.
    pub seguro: bool,
}

/// Contadores de la caché de páginas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContadoresPaginas {
    /// Páginas servidas desde la caché sin ir al formato.
    pub aciertos: u64,
    /// Páginas que hubo que traer del formato por un pedido.
    pub fallos: u64,
    /// Páginas traídas por adelantado.
    pub anticipadas: u64,
    /// Lecturas al formato (cada una trae uno o más tramos de páginas).
    pub lecturas_formato: u64,
    /// Escrituras al formato.
    pub escrituras_formato: u64,
    pub bytes_leidos_formato: u64,
    pub bytes_escritos_formato: u64,
    /// Páginas limpias sacadas por pasar del máximo.
    pub desalojadas: u64,
    /// Páginas limpias soltadas por presión de memoria.
    pub liberadas_por_presion: u64,
    /// Vaciados de un archivo que fallaron.
    pub fallos_de_vaciado: u64,
}

/// La caché de páginas de todos los volúmenes del servicio.
pub struct CachePaginas {
    marcos: Marcos,
    /// Por número de marco.
    paginas: Vec<Pagina>,
    cantidad: usize,
    enlaces: Enlaces,
    /// Las limpias, por orden de uso.
    limpias: Lista,
    nodos: BTreeMap<ClaveNodo, EstadoNodo>,
    /// Archivos que se quedaron sin páginas o sin nada por llevar: `podar` mira
    /// solo estos.
    por_podar: Vec<ClaveNodo>,
    /// Archivos con algo sin llevar al formato, por antigüedad.
    sucios: BTreeSet<(i64, IdVolumen, Nodo)>,
    total_sucias: usize,
    anticipos: VecDeque<Anticipo>,
    /// Donde se juntan las páginas de una lectura o una escritura al formato.
    trabajo: Vec<u8>,
    /// Páginas como mucho (se desalojan limpias al pasar).
    pub maximo_paginas: usize,
    /// Páginas sucias, en total, a partir de las cuales el servicio lleva lo
    /// más viejo al formato sin esperar el plazo.
    pub maximo_sucias: usize,
    /// Páginas como mucho de lectura anticipada (0 = nunca).
    pub anticipacion_maxima: u32,
    pub contadores: ContadoresPaginas,
    /// La credencial de quien pide la operación en curso: el servicio la
    /// pone antes de escribir, truncar o recibir páginas de un mapeo, y la
    /// caché la guarda con lo que queda sucio para llevarlo al formato con la
    /// credencial de quien lo escribió, no con la de quien dispare el vaciado.
    pub escritor: Option<Credencial>,
    /// Ir al formato cambia atributos sin que nadie lo pida: los bloques que ocupa al llevarle
    /// lo escrito, el tiempo de acceso al leer.
    pub versiones: Option<Versiones>,
}

impl CachePaginas {
    pub fn nueva(maximo_paginas: usize, maximo_sucias: usize, anticipacion_maxima: u32) -> CachePaginas {
        CachePaginas {
            marcos: Marcos::nuevo(PAGINA),
            paginas: Vec::new(),
            cantidad: 0,
            enlaces: Enlaces::default(),
            limpias: Lista::nueva(),
            nodos: BTreeMap::new(),
            por_podar: Vec::new(),
            sucios: BTreeSet::new(),
            total_sucias: 0,
            anticipos: VecDeque::new(),
            trabajo: Vec::new(),
            maximo_paginas: maximo_paginas.max(16),
            maximo_sucias: maximo_sucias.max(8),
            anticipacion_maxima,
            contadores: ContadoresPaginas::default(),
            escritor: None,
            versiones: None,
        }
    }

    fn cambio_de(&self, vol: IdVolumen, nodo: Nodo) {
        if let Some(v) = &self.versiones {
            v.cambio_de(u64::from(vol), nodo);
        }
    }

    /// Páginas que hay en la caché.
    pub fn cantidad(&self) -> usize {
        self.cantidad
    }

    /// Páginas sucias, en total.
    pub fn sucias(&self) -> usize {
        self.total_sucias
    }

    /// Páginas del archivo que hay en la caché y cuántas están sucias.
    pub fn de_nodo(&self, vol: IdVolumen, nodo: Nodo) -> (usize, usize) {
        match self.nodos.get(&(vol, nodo)) {
            Some(e) => (e.paginas.len(), e.sucias.len()),
            None => (0, 0),
        }
    }

    /// Si la caché guarda la página.
    pub fn tiene(&self, vol: IdVolumen, nodo: Nodo, pagina: u64) -> bool {
        self.marco_de(vol, nodo, pagina).is_some()
    }

    /// Cuántas páginas seguidas desde `desde` están en la caché, hasta `maximo`.
    pub fn seguidas(&self, vol: IdVolumen, nodo: Nodo, desde: u64, maximo: usize) -> usize {
        let Some(e) = self.nodos.get(&(vol, nodo)) else { return 0 };
        e.paginas.range(desde..).take(maximo).zip(desde..).take_while(|((p, _), esperada)| **p == *esperada).count()
    }

    /// El instante, en el reloj monotónico, desde el que hay algo sucio más
    /// viejo.
    pub fn sucio_mas_viejo(&self) -> Option<i64> {
        self.sucios.iter().next().map(|(d, _, _)| *d)
    }

    /// El archivo que lleva más tiempo sucio, si lo está desde el instante
    /// `limite` (reloj monotónico) o antes y ya puede reintentarse.
    pub fn primer_sucio(&self, limite: i64, ahora: i64) -> Option<(IdVolumen, Nodo)> {
        self.sucios
            .iter()
            .take_while(|(d, _, _)| *d <= limite)
            .find(|(_, v, n)| self.nodos.get(&(*v, *n)).map(|e| e.reintentar_desde <= ahora).unwrap_or(false))
            .map(|(_, v, n)| (*v, *n))
    }

    /// Los archivos sucios de un volumen que se pueden llevar ya, los más viejos
    /// primero, mientras quepan enteros en `maximo` páginas.
    pub fn sucios_que_caben(&self, vol: IdVolumen, maximo: usize, ahora: i64) -> Vec<Nodo> {
        let mut quedan = maximo;
        let mut elegidos = Vec::new();
        for (_, v, nodo) in &self.sucios {
            if quedan == 0 {
                break;
            }
            let Some(e) = self.nodos.get(&(*v, *nodo)).filter(|e| *v == vol && e.reintentar_desde <= ahora) else { continue };
            // Uno sin páginas (tamaño u hora) también cuesta.
            let cuesta = e.sucias.len().max(1);
            if cuesta <= quedan {
                quedan -= cuesta;
                elegidos.push(*nodo);
            }
        }
        elegidos
    }

    /// El archivo sigue sucio, pero lo que tenía de antes ya se llevó al
    /// formato: su plazo vuelve a contar desde `ahora`.
    pub fn renovar_plazo(&mut self, vol: IdVolumen, nodo: Nodo, ahora: i64) {
        if self.esta_sucio(vol, nodo) {
            self.quitar_sucio(vol, nodo);
            self.poner_sucio(vol, nodo, ahora);
        }
    }

    /// El instante (reloj monotónico, ns) en que vence el primer archivo
    /// sucio que se puede llevar al formato, dado el plazo de la escritura
    /// diferida; tiene en cuenta la espera tras un fallo.
    pub fn proximo_vencimiento(&self, plazo_ns: i64) -> Option<i64> {
        let mut menor: Option<i64> = None;
        for (desde, vol, nodo) in self.sucios.iter() {
            let reintento = self.nodos.get(&(*vol, *nodo)).map(|e| e.reintentar_desde).unwrap_or(0);
            let vence = desde.saturating_add(plazo_ns).max(reintento);
            menor = Some(menor.map_or(vence, |m| m.min(vence)));
            if reintento == 0 {
                break;
            }
        }
        menor
    }

    /// Los archivos sucios de un volumen.
    pub fn sucios_de_volumen(&self, vol: IdVolumen) -> Vec<Nodo> {
        self.nodos.range((vol, 0)..=(vol, u64::MAX)).filter(|(_, e)| e.necesita_vaciar()).map(|((_, n), _)| *n).collect()
    }

    /// Si el archivo tiene algo que llevar al formato.
    pub fn esta_sucio(&self, vol: IdVolumen, nodo: Nodo) -> bool {
        self.nodos.get(&(vol, nodo)).map(|e| e.necesita_vaciar()).unwrap_or(false)
    }

    // ---- Internos --------------------------------------------------------

    fn marco_de(&self, vol: IdVolumen, nodo: Nodo, pagina: u64) -> Option<u32> {
        self.nodos.get(&(vol, nodo))?.paginas.get(&pagina).copied()
    }

    /// Lo sucio no está en la lista: no se puede soltar.
    fn tocar(&mut self, marco: u32) {
        if !self.paginas[marco as usize].sucia {
            self.limpias.quitar(&mut self.enlaces, marco);
            self.limpias.poner(&mut self.enlaces, marco);
        }
    }

    /// Una página que no estaba, limpia, de un archivo con su estado asegurado.
    /// Quien la pide llena el marco entero.
    fn agregar_pagina(&mut self, vol: IdVolumen, nodo: Nodo, numero: u64) -> u32 {
        let marco = self.marcos.tomar();
        let pagina = Pagina { vol, nodo, numero, sucia: false };
        match self.paginas.get_mut(marco as usize) {
            Some(p) => *p = pagina,
            None => self.paginas.push(pagina),
        }
        self.limpias.poner(&mut self.enlaces, marco);
        self.est_mut(vol, nodo).paginas.insert(numero, marco);
        self.cantidad += 1;
        marco
    }

    fn ensuciar_pagina(&mut self, marco: u32) {
        let p = &mut self.paginas[marco as usize];
        if core::mem::replace(&mut p.sucia, true) {
            return;
        }
        let (vol, nodo, numero) = (p.vol, p.nodo, p.numero);
        self.limpias.quitar(&mut self.enlaces, marco);
        self.total_sucias += 1;
        self.est_mut(vol, nodo).sucias.insert(numero);
    }

    /// La página ya está en el formato.
    fn limpiar_pagina(&mut self, marco: u32) {
        let p = &mut self.paginas[marco as usize];
        if !core::mem::replace(&mut p.sucia, false) {
            return;
        }
        let (vol, nodo, numero) = (p.vol, p.nodo, p.numero);
        self.limpias.poner(&mut self.enlaces, marco);
        self.total_sucias -= 1;
        self.est_mut(vol, nodo).sucias.remove(&numero);
    }

    /// Saca una página de la caché (limpia o sucia, sin escribirla).
    fn quitar_pagina(&mut self, marco: u32) {
        let p = &self.paginas[marco as usize];
        let (vol, nodo, numero, sucia) = (p.vol, p.nodo, p.numero, p.sucia);
        if sucia {
            self.total_sucias -= 1;
        } else {
            self.limpias.quitar(&mut self.enlaces, marco);
        }
        let e = self.est_mut(vol, nodo);
        e.paginas.remove(&numero);
        if sucia {
            e.sucias.remove(&numero);
        }
        if e.paginas.is_empty() {
            self.por_podar.push((vol, nodo));
        }
        self.marcos.soltar(marco);
        self.cantidad -= 1;
    }

    fn poner_sucio(&mut self, vol: IdVolumen, nodo: Nodo, ahora_ns: i64) {
        if let Some(e) = self.nodos.get_mut(&(vol, nodo)) {
            if e.sucio_desde.is_none() {
                e.sucio_desde = Some(ahora_ns);
                self.sucios.insert((ahora_ns, vol, nodo));
            }
        }
    }

    fn quitar_sucio(&mut self, vol: IdVolumen, nodo: Nodo) {
        if let Some(e) = self.nodos.get_mut(&(vol, nodo)) {
            if let Some(d) = e.sucio_desde.take() {
                self.sucios.remove(&(d, vol, nodo));
            }
        }
    }

    /// Crea el estado del archivo si no lo había, con el tamaño que tiene en
    /// el formato.
    fn asegurar(&mut self, vol: IdVolumen, fs: &mut dyn SistemaArchivos, nodo: Nodo) -> Result<(), ErrorArchivos> {
        if self.nodos.contains_key(&(vol, nodo)) {
            return Ok(());
        }
        let a = fs.atributos(nodo)?;
        match a.tipo {
            TipoNodo::Archivo => {}
            TipoNodo::Directorio => return Err(ErrorArchivos::EsDirectorio),
            _ => return Err(ErrorArchivos::ArgumentoInvalido),
        }
        self.nodos.insert(
            (vol, nodo),
            EstadoNodo {
                tamano: a.tamano,
                tamano_formato: a.tamano,
                mtime: None,
                paginas: BTreeMap::new(),
                sucias: BTreeSet::new(),
                sucio_desde: None,
                reintentar_desde: 0,
                escritor: None,
            },
        );
        self.por_podar.push((vol, nodo));
        Ok(())
    }

    fn est(&self, vol: IdVolumen, nodo: Nodo) -> &EstadoNodo {
        self.nodos.get(&(vol, nodo)).expect("el estado se aseguró antes")
    }

    fn est_mut(&mut self, vol: IdVolumen, nodo: Nodo) -> &mut EstadoNodo {
        self.nodos.get_mut(&(vol, nodo)).expect("el estado se aseguró antes")
    }

    /// Trae del formato `n` páginas seguidas desde `primera` (las que ya
    /// están no se reemplazan).
    fn cargar_tramo(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        primera: u64,
        n: usize,
        anticipada: bool,
    ) -> Result<(), ErrorArchivos> {
        let mut buf = core::mem::take(&mut self.trabajo);
        if buf.len() < n * PAGINA {
            buf.resize(n * PAGINA, 0);
        }
        let traido = self.leer_del_formato(vol, fs, nodo, primera * PAGINA as u64, &mut buf[..n * PAGINA]);
        if traido.is_ok() {
            for (p, datos) in (primera..).zip(buf[..n * PAGINA].chunks_exact(PAGINA)) {
                if self.tiene(vol, nodo, p) {
                    continue;
                }
                let marco = self.agregar_pagina(vol, nodo, p);
                self.marcos.datos_mut(marco).copy_from_slice(datos);
                if anticipada {
                    self.contadores.anticipadas += 1;
                } else {
                    self.contadores.fallos += 1;
                }
            }
        }
        self.trabajo = buf;
        traido
    }

    /// Llena `destino` con lo que el formato tiene desde `inicio`, y con ceros
    /// lo que pasa de su final.
    fn leer_del_formato(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        inicio: u64,
        destino: &mut [u8],
    ) -> Result<(), ErrorArchivos> {
        let mut hecho = 0usize;
        if inicio < self.est(vol, nodo).tamano_formato {
            while hecho < destino.len() {
                let leidos = fs.leer(nodo, inicio + hecho as u64, &mut destino[hecho..])?;
                if leidos == 0 {
                    break;
                }
                hecho += leidos;
            }
            self.contadores.lecturas_formato += 1;
            self.contadores.bytes_leidos_formato += hecho as u64;
            self.cambio_de(vol, nodo);
        }
        destino[hecho..].fill(0);
        Ok(())
    }

    /// Trae lo que falte de las páginas `[desde, hasta]`, por tramos.
    fn asegurar_paginas(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        desde: u64,
        hasta: u64,
        anticipada: bool,
    ) -> Result<(), ErrorArchivos> {
        let mut p = desde;
        while p <= hasta {
            if self.tiene(vol, nodo, p) {
                if !anticipada {
                    self.contadores.aciertos += 1;
                }
                p += 1;
                continue;
            }
            let mut fin = p + 1;
            while fin <= hasta && !self.tiene(vol, nodo, fin) {
                fin += 1;
            }
            self.cargar_tramo(vol, fs, nodo, p, (fin - p) as usize, anticipada)?;
            p = fin;
        }
        Ok(())
    }

    // ---- Operaciones -----------------------------------------------------

    /// El tamaño visible del archivo.
    pub fn tamano(&mut self, vol: IdVolumen, fs: &mut dyn SistemaArchivos, nodo: Nodo) -> Result<u64, ErrorArchivos> {
        self.asegurar(vol, fs, nodo)?;
        Ok(self.est(vol, nodo).tamano)
    }

    /// Pone en `a` lo que la caché sabe mejor que el formato: el tamaño y las
    /// horas de un archivo con cambios sin llevar.
    pub fn superponer(&self, vol: IdVolumen, a: &mut Atributos) {
        if a.tipo != TipoNodo::Archivo {
            return;
        }
        if let Some(e) = self.nodos.get(&(vol, a.nodo)) {
            a.tamano = e.tamano;
            if let Some(t) = e.mtime {
                if t > a.modificacion {
                    a.modificacion = t;
                }
                if t > a.cambio {
                    a.cambio = t;
                }
            }
        }
    }

    /// La primera posición desde `pos` que son datos (o, con `hueco`, que es
    /// hueco; el final del archivo lo es). `None` si `pos` pasa del final o no
    /// quedan datos. Una página sucia siempre son datos: lo escrito que aún no
    /// llegó al formato no se cuenta como hueco.
    pub fn buscar_datos(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        pos: u64,
        hueco: bool,
    ) -> Result<Option<u64>, ErrorArchivos> {
        self.asegurar(vol, fs, nodo)?;
        let (tamano, tamano_formato) = {
            let e = self.est(vol, nodo);
            (e.tamano, e.tamano_formato)
        };
        if pos >= tamano {
            return Ok(None);
        }
        let pagina = PAGINA as u64;
        let mut p = pos;
        loop {
            let sucias = &self.est(vol, nodo).sucias;
            if hueco {
                while p < tamano && sucias.contains(&(p / pagina)) {
                    p = (p / pagina + 1) * pagina;
                }
            }
            let sucia = sucias.range(p / pagina..).next().map(|n| (n * pagina).max(p));
            let formato = if p < tamano_formato { fs.datos_desde(nodo, p)? } else { None };
            if !hueco {
                return Ok(formato.map(|(a, _)| a).into_iter().chain(sucia).min().filter(|a| *a < tamano));
            }
            match formato {
                Some((a, b)) if a <= p && b > p && p < tamano => p = b,
                _ => return Ok(Some(p.min(tamano))),
            }
        }
    }

    /// Lee hasta `destino.len()` bytes desde `pos`; devuelve cuántos (0 en o
    /// después del final). `sec` es el estado de lectura en secuencia del
    /// archivo abierto.
    pub fn leer(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        pos: u64,
        destino: &mut [u8],
        sec: &mut Secuencia,
    ) -> Result<usize, ErrorArchivos> {
        self.asegurar(vol, fs, nodo)?;
        let tamano = self.est(vol, nodo).tamano;
        if pos >= tamano || destino.is_empty() {
            return Ok(0);
        }
        let n = (destino.len() as u64).min(tamano - pos) as usize;
        let p0 = pos / PAGINA as u64;
        let p1 = (pos + n as u64 - 1) / PAGINA as u64;
        self.asegurar_paginas(vol, fs, nodo, p0, p1, false)?;
        let mut hecho = 0usize;
        for p in p0..=p1 {
            let actual = pos + hecho as u64;
            let dentro = (actual % PAGINA as u64) as usize;
            let trozo = (PAGINA - dentro).min(n - hecho);
            if let Some(marco) = self.marco_de(vol, nodo, p) {
                destino[hecho..hecho + trozo].copy_from_slice(&self.marcos.datos(marco)[dentro..dentro + trozo]);
                self.tocar(marco);
            }
            hecho += trozo;
        }
        // Lectura anticipada si va en secuencia: lo que quede por delante nunca
        // baja de media ventana.
        let en_secuencia = pos == sec.fin_esperado;
        sec.fin_esperado = pos + n as u64;
        let maxima = self.ventana_maxima();
        if !en_secuencia || maxima == 0 {
            sec.ventana = 0;
            sec.anticipado = 0;
            return Ok(n);
        }
        sec.ventana = if sec.ventana == 0 { VENTANA_INICIAL } else { sec.ventana.saturating_mul(2) }.min(maxima);
        let ventana = u64::from(sec.ventana);
        let siguiente = p1 + 1;
        let desde = sec.anticipado.max(siguiente);
        let hasta = (p1 + ventana).min((tamano - 1) / PAGINA as u64);
        if desde - siguiente <= ventana / 2 && desde <= hasta {
            sec.anticipado = hasta + 1;
            self.anotar_anticipo(Anticipo { vol, nodo, desde, hasta, seguro: true });
        }
        Ok(n)
    }

    // ---- Lectura anticipada ----------------------------------------------

    /// Páginas que se anticipan como mucho: lo configurado, sin que eche a lo
    /// demás de una caché chica.
    pub fn ventana_maxima(&self) -> u32 {
        (self.anticipacion_maxima as usize).min(self.maximo_paginas / 4) as u32
    }

    pub fn anotar_anticipo(&mut self, a: Anticipo) {
        if self.anticipos.len() >= MAXIMO_ANTICIPOS {
            self.anticipos.pop_front();
        }
        self.anticipos.push_back(a);
    }

    pub fn hay_anticipos(&self) -> bool {
        !self.anticipos.is_empty()
    }

    /// Si hay alguno de quien lee en secuencia.
    pub fn hay_anticipo_seguro(&self) -> bool {
        self.anticipos.iter().any(|a| a.seguro)
    }

    /// Una parte del próximo anticipo, a lo más `PAGINAS_POR_ANTICIPO`. Los que
    /// no son seguros, solo con `ocioso`.
    pub fn siguiente_anticipo(&mut self, ocioso: bool) -> Option<Anticipo> {
        let i = self.anticipos.iter().position(|a| a.seguro).or_else(|| (ocioso && self.hay_anticipos()).then_some(0))?;
        let a = &mut self.anticipos[i];
        let parte = Anticipo { hasta: a.hasta.min(a.desde + PAGINAS_POR_ANTICIPO - 1), ..*a };
        a.desde = parte.hasta + 1;
        if a.desde > a.hasta {
            self.anticipos.remove(i);
        }
        Some(parte)
    }

    /// Trae lo que falte de un anticipo, si la caché todavía conoce el archivo.
    /// Es de mejor esfuerzo: un fallo del formato aquí lo vuelve a encontrar la
    /// lectura que sí lo pida.
    pub fn anticipar(&mut self, fs: &mut dyn SistemaArchivos, a: &Anticipo) -> Result<(), ErrorArchivos> {
        let Some(tamano) = self.nodos.get(&(a.vol, a.nodo)).map(|e| e.tamano) else { return Ok(()) };
        let hasta = a.hasta.min(tamano.div_ceil(PAGINA as u64).saturating_sub(1));
        if tamano > 0 && a.desde <= hasta {
            self.asegurar_paginas(a.vol, fs, a.nodo, a.desde, hasta, true)?;
        }
        Ok(())
    }

    /// Trae las páginas que una escritura de `[pos, fin)` tocaría solo en parte.
    pub fn traer_orillas(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        pos: u64,
        fin: u64,
    ) -> Result<(), ErrorArchivos> {
        self.asegurar(vol, fs, nodo)?;
        let tamano = self.est(vol, nodo).tamano;
        for orilla in [pos, fin] {
            let p = orilla / PAGINA as u64;
            // Después del final no hay páginas que traer.
            if orilla % PAGINA as u64 != 0 && p * (PAGINA as u64) < tamano && !self.tiene(vol, nodo, p) {
                self.cargar_tramo(vol, fs, nodo, p, 1, false)?;
            }
        }
        Ok(())
    }

    /// Escribe en la caché; las páginas tocadas quedan sucias. Devuelve
    /// cuántos bytes escribió (menos que `origen.len()` solo si falló una
    /// lectura a medio camino y ya había escrito algo).
    pub fn escribir(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        pos: u64,
        origen: &[u8],
        ahora: Tiempo,
        ahora_ns: i64,
    ) -> Result<usize, ErrorArchivos> {
        self.asegurar(vol, fs, nodo)?;
        if origen.is_empty() {
            return Ok(0);
        }
        let fin = pos.checked_add(origen.len() as u64).ok_or(ErrorArchivos::ArchivoGrande)?;
        if fin > i64::MAX as u64 {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        let mut hecho = 0usize;
        while hecho < origen.len() {
            let actual = pos + hecho as u64;
            let p = actual / PAGINA as u64;
            let dentro = (actual % PAGINA as u64) as usize;
            let trozo = (PAGINA - dentro).min(origen.len() - hecho);
            if !self.tiene(vol, nodo, p) && (dentro != 0 || trozo != PAGINA) {
                if let Err(e) = self.cargar_tramo(vol, fs, nodo, p, 1, false) {
                    if hecho == 0 {
                        return Err(e);
                    }
                    break;
                }
            }
            let marco = match self.marco_de(vol, nodo, p) {
                Some(marco) => marco,
                None => self.agregar_pagina(vol, nodo, p),
            };
            self.marcos.datos_mut(marco)[dentro..dentro + trozo].copy_from_slice(&origen[hecho..hecho + trozo]);
            self.ensuciar_pagina(marco);
            hecho += trozo;
        }
        let quien = self.escritor;
        let e = self.est_mut(vol, nodo);
        let nuevo_fin = pos + hecho as u64;
        if nuevo_fin > e.tamano {
            e.tamano = nuevo_fin;
        }
        e.mtime = Some(ahora);
        e.escritor = quien;
        self.poner_sucio(vol, nodo, ahora_ns);
        Ok(hecho)
    }

    /// Cambia el tamaño del archivo. Encoger se aplica enseguida al formato;
    /// crecer solo mueve el tamaño de la caché.
    pub fn truncar(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        nuevo: u64,
        ahora: Tiempo,
        ahora_ns: i64,
    ) -> Result<(), ErrorArchivos> {
        self.asegurar(vol, fs, nodo)?;
        if nuevo > i64::MAX as u64 {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        let (tamano, tamano_formato) = {
            let e = self.est(vol, nodo);
            (e.tamano, e.tamano_formato)
        };
        if nuevo < tamano {
            // Primero el formato (si falla, la caché queda como estaba).
            if nuevo < tamano_formato {
                fs.poner_hora(ahora);
                fs.poner_credencial(self.escritor);
                fs.truncar(nodo, nuevo)?;
                self.est_mut(vol, nodo).tamano_formato = nuevo;
            }
            let primera_fuera = nuevo.div_ceil(PAGINA as u64);
            let fuera: Vec<u32> = self.est(vol, nodo).paginas.range(primera_fuera..).map(|(_, m)| *m).collect();
            for k in fuera {
                self.quitar_pagina(k);
            }
            let resto = (nuevo % PAGINA as u64) as usize;
            if resto != 0 {
                if let Some(marco) = self.marco_de(vol, nodo, nuevo / PAGINA as u64) {
                    self.marcos.datos_mut(marco)[resto..].fill(0);
                }
            }
            let e = self.est_mut(vol, nodo);
            e.tamano = nuevo;
            if e.tamano_formato > nuevo {
                e.tamano_formato = nuevo;
            }
        } else if nuevo > tamano {
            self.est_mut(vol, nodo).tamano = nuevo;
        }
        let quien = self.escritor;
        let e = self.est_mut(vol, nodo);
        e.mtime = Some(ahora);
        e.escritor = quien;
        self.poner_sucio(vol, nodo, ahora_ns);
        Ok(())
    }

    /// Recibe el contenido de una página escrita por un mapeo en memoria
    /// (`datos` es la página completa tal como está en el mapeo) y la deja
    /// sucia en la caché. Lo que pasa del tamaño del archivo se descarta.
    pub fn recibir_pagina(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        pagina: u64,
        datos: &[u8],
        ahora: Tiempo,
        ahora_ns: i64,
    ) -> Result<(), ErrorArchivos> {
        self.asegurar(vol, fs, nodo)?;
        let tamano = self.est(vol, nodo).tamano;
        let inicio = pagina * PAGINA as u64;
        if inicio >= tamano {
            return Ok(());
        }
        let validos = ((tamano - inicio).min(PAGINA as u64)) as usize;
        let n = validos.min(datos.len());
        let marco = match self.marco_de(vol, nodo, pagina) {
            Some(marco) => marco,
            None => self.agregar_pagina(vol, nodo, pagina),
        };
        let copia = self.marcos.datos_mut(marco);
        copia[..n].copy_from_slice(&datos[..n]);
        copia[n..].fill(0);
        self.ensuciar_pagina(marco);
        let quien = self.escritor;
        let e = self.est_mut(vol, nodo);
        e.mtime = Some(ahora);
        e.escritor = quien;
        self.poner_sucio(vol, nodo, ahora_ns);
        Ok(())
    }

    /// Descarta la copia de las páginas limpias de un rango (cambió por otro
    /// camino) y devuelve cuántas quitó.
    pub fn invalidar_rango(&mut self, vol: IdVolumen, nodo: Nodo, desde: u64, hasta: u64) -> usize {
        let Some(e) = self.nodos.get(&(vol, nodo)) else { return 0 };
        let limpias: Vec<u32> =
            e.paginas.range(desde..=hasta).map(|(_, m)| *m).filter(|m| !self.paginas[*m as usize].sucia).collect();
        let n = limpias.len();
        for k in limpias {
            self.quitar_pagina(k);
        }
        n
    }

    /// Lleva al formato todo lo que el archivo tiene sin llevar: las páginas
    /// sucias (juntando las seguidas), el tamaño y la hora de modificación.
    /// Si falla, lo que no se escribió sigue sucio y el error se devuelve.
    pub fn vaciar_nodo(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        ahora: Tiempo,
        ahora_ns: i64,
    ) -> Result<(), ErrorArchivos> {
        self.vaciar_parte(vol, fs, nodo, ahora, ahora_ns, usize::MAX).map(|_| ())
    }

    /// Como `vaciar_nodo`, pero lleva a lo más `maximo` páginas. Devuelve
    /// `true` si el archivo quedó entero en el formato.
    pub fn vaciar_parte(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        ahora: Tiempo,
        ahora_ns: i64,
        maximo: usize,
    ) -> Result<bool, ErrorArchivos> {
        let Some(e) = self.nodos.get(&(vol, nodo)) else { return Ok(true) };
        if !e.necesita_vaciar() {
            self.quitar_sucio(vol, nodo);
            return Ok(true);
        }
        let hora = e.mtime.unwrap_or(ahora);
        let sucias: Vec<u64> = e.sucias.iter().take(maximo).copied().collect();
        let tamano = e.tamano;
        let quien = e.escritor;
        fs.poner_hora(hora);
        fs.poner_credencial(quien);
        let mut buf = core::mem::take(&mut self.trabajo);
        let resultado = self.escribir_paginas(vol, fs, nodo, &sucias, tamano, &mut buf);
        self.trabajo = buf;
        if resultado.is_ok() && !self.est(vol, nodo).sucias.is_empty() {
            self.est_mut(vol, nodo).reintentar_desde = 0;
            return Ok(false);
        }
        let resultado = resultado.and_then(|()| {
            let e = self.est(vol, nodo);
            if e.tamano_formato != tamano {
                fs.truncar(nodo, tamano)?;
                self.est_mut(vol, nodo).tamano_formato = tamano;
            }
            Ok(())
        });
        match resultado {
            Ok(()) => {
                let e = self.est_mut(vol, nodo);
                e.mtime = None;
                e.reintentar_desde = 0;
                self.quitar_sucio(vol, nodo);
                self.por_podar.push((vol, nodo));
                Ok(true)
            }
            Err(error) => {
                self.contadores.fallos_de_vaciado += 1;
                self.est_mut(vol, nodo).reintentar_desde = ahora_ns.saturating_add(ESPERA_TRAS_FALLO_NS);
                Err(error)
            }
        }
    }

    fn escribir_paginas(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        nodo: Nodo,
        sucias: &[u64],
        tamano: u64,
        buf: &mut Vec<u8>,
    ) -> Result<(), ErrorArchivos> {
        let mut i = 0usize;
        while i < sucias.len() {
            let primera = sucias[i];
            let inicio = primera * PAGINA as u64;
            if inicio >= tamano {
                // Una página entera después del final no debería existir:
                // se descarta.
                if let Some(marco) = self.marco_de(vol, nodo, primera) {
                    self.quitar_pagina(marco);
                }
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < sucias.len() && sucias[j] == sucias[j - 1] + 1 && j - i < PAGINAS_POR_ESCRITURA {
                j += 1;
            }
            let fin_bytes = ((sucias[j - 1] + 1) * PAGINA as u64).min(tamano);
            let largo = (fin_bytes - inicio) as usize;
            buf.clear();
            for p in &sucias[i..j] {
                match self.marco_de(vol, nodo, *p) {
                    Some(marco) => buf.extend_from_slice(self.marcos.datos(marco)),
                    None => buf.extend_from_slice(&[0u8; PAGINA]),
                }
            }
            buf.truncate(largo);
            let mut hecho = 0usize;
            while hecho < largo {
                let r = fs.escribir(nodo, inicio + hecho as u64, &buf[hecho..]);
                self.cambio_de(vol, nodo);
                let n = r?;
                if n == 0 {
                    return Err(ErrorArchivos::SinEspacio);
                }
                hecho += n;
            }
            self.contadores.escrituras_formato += 1;
            self.contadores.bytes_escritos_formato += largo as u64;
            let e = self.est_mut(vol, nodo);
            if inicio + largo as u64 > e.tamano_formato {
                e.tamano_formato = inicio + largo as u64;
            }
            for p in &sucias[i..j] {
                if let Some(marco) = self.marco_de(vol, nodo, *p) {
                    self.limpiar_pagina(marco);
                }
            }
            i = j;
        }
        Ok(())
    }

    /// Lleva al formato todos los archivos sucios del volumen. Sigue con los
    /// demás si uno falla y devuelve el primer error.
    pub fn vaciar_volumen(
        &mut self,
        vol: IdVolumen,
        fs: &mut dyn SistemaArchivos,
        ahora: Tiempo,
        ahora_ns: i64,
    ) -> Result<(), ErrorArchivos> {
        let mut primero = None;
        for nodo in self.sucios_de_volumen(vol) {
            if let Err(e) = self.vaciar_nodo(vol, fs, nodo, ahora, ahora_ns) {
                primero.get_or_insert(e);
            }
        }
        match primero {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Olvida todo lo del archivo, sucio incluido (el archivo ya no existe).
    pub fn olvidar_nodo(&mut self, vol: IdVolumen, nodo: Nodo) {
        let marcos: Vec<u32> = self.nodos.get(&(vol, nodo)).map(|e| e.paginas.values().copied().collect()).unwrap_or_default();
        for m in marcos {
            self.quitar_pagina(m);
        }
        self.quitar_sucio(vol, nodo);
        self.nodos.remove(&(vol, nodo));
    }

    /// Olvida todo lo del volumen (se desmontó).
    pub fn olvidar_volumen(&mut self, vol: IdVolumen) {
        let nodos: Vec<Nodo> = self.nodos.range((vol, 0)..=(vol, u64::MAX)).map(|((_, n), _)| *n).collect();
        for n in nodos {
            self.olvidar_nodo(vol, n);
        }
    }

    /// Suelta el estado de los archivos que ya no tienen páginas ni nada por
    /// llevar.
    fn podar(&mut self) {
        while let Some(k) = self.por_podar.pop() {
            if self.nodos.get(&k).is_some_and(|e| e.paginas.is_empty() && !e.necesita_vaciar()) {
                self.nodos.remove(&k);
            }
        }
    }

    /// Saca páginas limpias, las menos usadas, hasta que la caché no pase de
    /// su máximo. Devuelve cuántas páginas de más quedan (todas sucias).
    pub fn desalojar_exceso(&mut self) -> usize {
        while self.cantidad > self.maximo_paginas
            && let Some(marco) = self.limpias.primero()
        {
            self.quitar_pagina(marco);
            self.contadores.desalojadas += 1;
        }
        self.podar();
        self.cantidad.saturating_sub(self.maximo_paginas)
    }

    /// Suelta hasta `cuantas` páginas limpias, las menos usadas (presión de
    /// memoria), y devuelve su memoria al núcleo. Dice cuántas soltó.
    pub fn liberar_limpias(&mut self, cuantas: usize) -> usize {
        let mut n = 0usize;
        while n < cuantas
            && let Some(marco) = self.limpias.primero()
        {
            self.quitar_pagina(marco);
            n += 1;
        }
        self.marcos.devolver();
        self.contadores.liberadas_por_presion += n as u64;
        self.podar();
        n
    }
}
