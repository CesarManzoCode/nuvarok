//! Nodos: validar que un número es un nodo vivo, crear y liberar nodos, y el
//! contenido de los archivos (lectura, escritura, truncamiento y datos en
//! línea).
//!
//! # Datos en línea
//!
//! Con `inline_data`, un archivo chico guarda su contenido en los 60 bytes de
//! `i_block` y, si no caben, el resto en el atributo `system.data` dentro del
//! nodo. Esta pieza los lee. Cualquier modificación del contenido (escribir,
//! truncar, agregar o quitar entradas de un directorio) primero lo expande a un
//! bloque normal, y nunca crea nodos nuevos en línea: así la lógica de
//! escritura trabaja siempre con bloques.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{Aparato, Atributos, ErrorArchivos, Permisos, Tiempo, TipoNodo};
use comun::bloques::AparatoBloques;

use crate::atributos::Atributo;
use crate::extents::Mapeo;
use crate::formato::*;
use crate::volumen::{R, Volumen};

/// Cuántos bloques se liberan por transacción al truncar un archivo con extents.
/// La tanda también se corta por lo que ensucia (`ext_truncar`), así que puede ser grande:
/// cada tanda es una transacción con sus dos barreras.
const PRESUPUESTO_EXTENTS: i64 = 16384;
/// Lo mismo con el mapa clásico y en los directorios, donde solo corta este tope.
const PRESUPUESTO_CLASICO: i64 = 1024;
/// Cuánto se lee o escribe de una vez, en bytes.
const TROZO: usize = 1 << 20;

impl<B: AparatoBloques> Volumen<B> {
    // -----------------------------------------------------------------------
    // Validar nodos
    // -----------------------------------------------------------------------

    /// Convierte el número de la interfaz en uno del formato.
    pub(crate) fn numero_de(&self, nodo: u64) -> R<u32> {
        if nodo == 0 || nodo > self.g.inodos as u64 {
            return Err(ErrorArchivos::NodoInvalido);
        }
        Ok(nodo as u32)
    }

    /// El nodo `n` si está vivo: asignado, con tipo conocido y con nombres (o
    /// conservado como huérfano).
    pub(crate) fn nodo_vivo(&mut self, n: u32) -> R<Inodo> {
        if n == 0 || n > self.g.inodos {
            return Err(ErrorArchivos::NodoInvalido);
        }
        if n != INODO_RAIZ && n < self.g.primer_ino {
            return Err(ErrorArchivos::NodoInvalido);
        }
        if !self.inodo_asignado(n)? {
            return Err(ErrorArchivos::NodoInvalido);
        }
        let ino = self.leer_inodo_crudo(n)?;
        if ino.modo() == 0 {
            return Err(ErrorArchivos::NodoInvalido);
        }
        if ino.tipo().is_none() {
            return Err(self.dano("tipo del nodo desconocido", n as u64, MODO_REGULAR as u64, (ino.modo() & MODO_TIPO) as u64));
        }
        if ino.enlaces() == 0 && !self.huerfanos.conservados.contains(&n) {
            return Err(ErrorArchivos::NodoInvalido);
        }
        Ok(ino)
    }

    pub(crate) fn es_en_linea(&self, ino: &Inodo) -> bool {
        ino.tiene_bandera(FLAG_DATOS_EN_LINEA)
    }

    pub(crate) fn simbolico_rapido(&self, ino: &Inodo) -> bool {
        if !ino.es_enlace() || self.es_en_linea(ino) {
            return false;
        }
        let extra = if ino.acl(self.r.es64) != 0 { 1 } else { 0 };
        self.bloques_del_nodo(ino).saturating_sub(extra) == 0
    }

    /// Si `i_block` del nodo es un mapa de bloques o extents.
    pub(crate) fn tiene_mapa(&self, ino: &Inodo) -> bool {
        if self.es_en_linea(ino) {
            return false;
        }
        match ino.tipo() {
            Some(TipoNodo::Archivo) | Some(TipoNodo::Directorio) => true,
            Some(TipoNodo::EnlaceSimbolico) => !self.simbolico_rapido(ino),
            _ => false,
        }
    }

    // -----------------------------------------------------------------------
    // Atributos
    // -----------------------------------------------------------------------

    pub(crate) fn decodificar_aparato(&self, ino: &Inodo) -> Aparato {
        let b = ino.bloque();
        let viejo = l32(b, 0);
        if viejo != 0 {
            Aparato { mayor: (viejo >> 8) & 0xFF, menor: viejo & 0xFF }
        } else {
            let n = l32(b, 4);
            Aparato { mayor: (n & 0xFFF00) >> 8, menor: (n & 0xFF) | ((n >> 12) & 0xFFF00) }
        }
    }

    pub(crate) fn codificar_aparato(&self, ino: &mut Inodo, a: Aparato) {
        let b = ino.bloque_mut();
        for x in b.iter_mut() {
            *x = 0;
        }
        if a.mayor < 256 && a.menor < 256 {
            e32(b, 0, (a.mayor << 8) | a.menor);
        } else {
            e32(b, 4, (a.menor & 0xFF) | (a.mayor << 8) | ((a.menor & !0xFF) << 12));
        }
    }

    pub(crate) fn atributos_de(&self, ino: &Inodo) -> Atributos {
        let tipo = ino.tipo().unwrap_or(TipoNodo::Archivo);
        let enorme = self.r.enorme && ino.tiene_bandera(FLAG_ENORME);
        let crudo = ino.bloques_crudo(self.r.enorme);
        let bloques = if enorme { crudo * (self.tb as u64 / 512) } else { crudo };
        let cambio = ino.cambio();
        Atributos {
            nodo: ino.num as u64,
            tipo,
            permisos: ino.permisos(),
            dueno: ino.uid(),
            grupo: ino.gid(),
            tamano: ino.tamano(self.r.dir_grande),
            enlaces: ino.enlaces(),
            bloques,
            aparato: if tipo.es_aparato() { Some(self.decodificar_aparato(ino)) } else { None },
            acceso: ino.acceso(),
            modificacion: ino.modificacion(),
            cambio,
            creacion: ino.creacion().unwrap_or(cambio),
        }
    }

    /// Actualiza el tiempo de acceso al estilo `relatime`: solo si es anterior
    /// a la modificación o al cambio, o tiene más de un día.
    pub(crate) fn tocar_acceso(&mut self, ino: &mut Inodo) -> R<()> {
        if self.solo_lectura || self.no_actualizar_acceso || self.hora.segundos <= 0 || ino.tiene_bandera(FLAG_SIN_ACCESO) {
            return Ok(());
        }
        let a = ino.acceso();
        let ahora = self.hora;
        let m = ino.modificacion();
        let c = ino.cambio();
        let viejo = (a.segundos, a.nanosegundos) <= (m.segundos, m.nanosegundos)
            || (a.segundos, a.nanosegundos) <= (c.segundos, c.nanosegundos)
            || ahora.segundos - a.segundos >= 86_400;
        if !viejo {
            return Ok(());
        }
        ino.poner_acceso(ahora);
        self.escribir_inodo(ino)
    }

    // -----------------------------------------------------------------------
    // Datos en línea
    // -----------------------------------------------------------------------

    /// Lo guardado en línea (hasta el tamaño del nodo).
    pub(crate) fn contenido_en_linea(&mut self, ino: &Inodo) -> R<Vec<u8>> {
        let tam = ino.tamano(false) as usize;
        let mut v: Vec<u8> = ino.bloque()[..tam.min(ino::LARGO_BLOQUE)].to_vec();
        if tam > ino::LARGO_BLOQUE {
            let atrs = self.atr_leer_en_nodo(ino)?;
            let resto = atrs.iter().find(|a| a.indice == 7 && a.nombre == b"data");
            match resto {
                Some(a) => v.extend_from_slice(&a.valor),
                None => {
                    return Err(self.dano("datos en línea sin su atributo", ino.num as u64, tam as u64, ino::LARGO_BLOQUE as u64));
                }
            }
            if v.len() < tam {
                return Err(self.dano("datos en línea más cortos que el tamaño", ino.num as u64, tam as u64, v.len() as u64));
            }
            v.truncate(tam);
        }
        Ok(v)
    }

    /// Quita el atributo `system.data` y saca el nodo del modo en línea,
    /// dejándolo con un mapa vacío.
    pub(crate) fn salir_de_en_linea(&mut self, ino: &mut Inodo) -> R<()> {
        let mut todos = self.atr_leer_todos(ino)?;
        todos.retain(|a| !(a.indice == 7 && a.nombre == b"data"));
        for x in ino.bloque_mut().iter_mut() {
            *x = 0;
        }
        let f = ino.banderas() & !FLAG_DATOS_EN_LINEA;
        if self.r.extents {
            ino.poner_banderas(f | FLAG_EXTENTS);
            self.ext_iniciar_raiz(ino);
        } else {
            ino.poner_banderas(f);
        }
        self.atr_guardar(ino, &todos)
    }

    /// Pasa un archivo en línea a bloques.
    pub(crate) fn expandir_archivo_en_linea(&mut self, ino: &mut Inodo) -> R<()> {
        let contenido = self.contenido_en_linea(ino)?;
        self.salir_de_en_linea(ino)?;
        if !contenido.is_empty() {
            let (pb, _) = self.asignar_rango(ino, 0, 1)?;
            let mut bloque = vec![0u8; self.tb];
            bloque[..contenido.len()].copy_from_slice(&contenido);
            self.escribir_datos(pb, &bloque)?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Leer
    // -----------------------------------------------------------------------

    /// Lee del contenido del nodo; los huecos leen ceros.
    pub(crate) fn leer_contenido(&mut self, ino: &Inodo, pos: u64, destino: &mut [u8]) -> R<usize> {
        let tam = ino.tamano(self.r.dir_grande);
        if pos >= tam || destino.is_empty() {
            return Ok(0);
        }
        let n = (destino.len() as u64).min(tam - pos) as usize;
        let destino = &mut destino[..n];
        if self.es_en_linea(ino) {
            let c = self.contenido_en_linea(ino)?;
            let p = pos as usize;
            let fin = (p + n).min(c.len());
            let copiados = fin.saturating_sub(p);
            if copiados > 0 {
                destino[..copiados].copy_from_slice(&c[p..fin]);
            }
            for x in &mut destino[copiados..] {
                *x = 0;
            }
            return Ok(n);
        }
        if !self.tiene_mapa(ino) {
            // Enlace simbólico rápido leído como contenido.
            let b = ino.bloque();
            let p = pos as usize;
            let fin = (p + n).min(ino::LARGO_BLOQUE);
            let copiados = fin.saturating_sub(p);
            if copiados > 0 {
                destino[..copiados].copy_from_slice(&b[p..fin]);
            }
            for x in &mut destino[copiados..] {
                *x = 0;
            }
            return Ok(n);
        }
        let tb = self.tb as u64;
        let maximo_bloques = (TROZO / self.tb).max(1) as u64;
        let mut hecho = 0usize;
        while hecho < n {
            let cur = pos + hecho as u64;
            let lb = cur / tb;
            let off = (cur % tb) as usize;
            let falta = n - hecho;
            let necesarios = (off + falta).div_ceil(self.tb) as u64;
            match self.mapear(ino, lb, necesarios.min(maximo_bloques))? {
                Mapeo::Hueco { hasta } => {
                    let hasta_byte = hasta.saturating_mul(tb);
                    let cuanto = ((hasta_byte - cur).min(falta as u64)) as usize;
                    for x in &mut destino[hecho..hecho + cuanto] {
                        *x = 0;
                    }
                    hecho += cuanto;
                }
                Mapeo::Mapeado { fisico, cantidad, sin_iniciar } => {
                    let cuanto = ((cantidad * tb - off as u64).min(falta as u64)) as usize;
                    if sin_iniciar {
                        for x in &mut destino[hecho..hecho + cuanto] {
                            *x = 0;
                        }
                    } else if off == 0 && cuanto % self.tb == 0 {
                        self.leer_datos(fisico, &mut destino[hecho..hecho + cuanto])?;
                    } else {
                        let nb = (off + cuanto).div_ceil(self.tb);
                        let mut tmp = vec![0u8; nb * self.tb];
                        self.leer_datos(fisico, &mut tmp)?;
                        destino[hecho..hecho + cuanto].copy_from_slice(&tmp[off..off + cuanto]);
                    }
                    hecho += cuanto;
                }
            }
        }
        Ok(n)
    }

    // -----------------------------------------------------------------------
    // Escribir
    // -----------------------------------------------------------------------

    /// Escribe en un nodo con mapa. Si el espacio se acaba habiendo escrito
    /// algo, devuelve lo escrito; si no, `SinEspacio`. Actualiza el tamaño en
    /// el nodo (no lo escribe al disco, salvo en los pasos intermedios).
    pub(crate) fn escribir_contenido(&mut self, ino: &mut Inodo, pos: u64, datos: &[u8]) -> R<usize> {
        let tb = self.tb as u64;
        let maximo_bloques = (TROZO / self.tb).max(1) as u64;
        let total = datos.len();
        self.ceros_tras_el_fin(ino, pos.saturating_add(total as u64))?;
        let mut hecho = 0usize;
        let mut confirmado = false;
        while hecho < total {
            let cur = pos + hecho as u64;
            let lb = cur / tb;
            let off = (cur % tb) as usize;
            let falta = total - hecho;
            let necesarios = (off + falta).div_ceil(self.tb) as u64;
            let (fisico, bloques, nuevo, sin_iniciar) = match self.mapear(ino, lb, necesarios.min(maximo_bloques))? {
                Mapeo::Hueco { hasta } => {
                    let tope = necesarios.min(maximo_bloques).min(hasta.saturating_sub(lb)).max(1);
                    match self.asignar_rango(ino, lb, tope) {
                        Ok((pb, got)) => (pb, got, true, false),
                        Err(ErrorArchivos::SinEspacio) if hecho > 0 && self.espera_confirmar && !confirmado => {
                            // Lo escrito hasta aquí es un lugar seguro, como al
                            // llegar al umbral: se confirma y se sigue (E-290).
                            confirmado = true;
                            self.escribir_inodo(ino)?;
                            self.paso_intermedio()?;
                            continue;
                        }
                        Err(ErrorArchivos::SinEspacio) | Err(ErrorArchivos::SinNodos) if hecho > 0 => break,
                        Err(e) => return Err(e),
                    }
                }
                Mapeo::Mapeado { fisico, cantidad, sin_iniciar } => (fisico, cantidad, false, sin_iniciar),
            };
            let cuanto = ((bloques * tb - off as u64).min(falta as u64)) as usize;
            if sin_iniciar {
                self.ext_inicializar(ino, lb, lb + bloques)?;
            }
            let ya_cero = nuevo || sin_iniciar;
            let completo = off == 0 && cuanto % self.tb == 0;
            if completo {
                self.escribir_datos(fisico, &datos[hecho..hecho + cuanto])?;
            } else {
                let mut tmp = vec![0u8; bloques as usize * self.tb];
                if !ya_cero {
                    if off != 0 {
                        let mut b0 = vec![0u8; self.tb];
                        self.leer_datos(fisico, &mut b0)?;
                        tmp[..self.tb].copy_from_slice(&b0);
                    }
                    let ultimo = (off + cuanto - 1) / self.tb;
                    if (off + cuanto) % self.tb != 0 && (ultimo > 0 || off == 0) {
                        let mut b1 = vec![0u8; self.tb];
                        self.leer_datos(fisico + ultimo as u64, &mut b1)?;
                        tmp[ultimo * self.tb..(ultimo + 1) * self.tb].copy_from_slice(&b1);
                    }
                }
                tmp[off..off + cuanto].copy_from_slice(&datos[hecho..hecho + cuanto]);
                let usados = (off + cuanto).div_ceil(self.tb);
                self.escribir_datos(fisico, &tmp[..usados * self.tb])?;
            }
            hecho += cuanto;
            let fin = pos + hecho as u64;
            if fin > ino.tamano(self.r.dir_grande) {
                ino.poner_tamano(fin);
            }
            if self.sucios.len() >= self.umbral && hecho < total {
                self.escribir_inodo(ino)?;
                self.paso_intermedio()?;
            }
        }
        Ok(hecho)
    }

    // -----------------------------------------------------------------------
    // Truncar
    // -----------------------------------------------------------------------

    /// Antes de que un archivo crezca, pone en ceros lo que queda de su
    /// último bloque después del fin viejo. Ahí puede haber bytes de antes de
    /// achicarlo: achicar no escribe datos (un dato escrito directo antes de
    /// confirmar el tamaño nuevo quedaría a la vista si la luz se corta en el
    /// medio; ver E-096), así que quien agranda limpia. Es una escritura de
    /// datos como cualquier otra: va antes de la transacción que confirma el
    /// tamaño mayor, y si la luz se corta antes, lo que cambió está después
    /// del fin del archivo y no se ve.
    fn ceros_tras_el_fin(&mut self, ino: &Inodo, nuevo_fin: u64) -> R<()> {
        let viejo = ino.tamano(self.r.dir_grande);
        if nuevo_fin <= viejo {
            return Ok(());
        }
        let tb = self.tb as u64;
        let off = (viejo % tb) as usize;
        if off == 0 {
            return Ok(());
        }
        if let Mapeo::Mapeado { fisico, sin_iniciar: false, .. } = self.mapear(ino, viejo / tb, 1)? {
            let mut b = vec![0u8; self.tb];
            self.leer_datos(fisico, &mut b)?;
            if b[off..].iter().any(|&x| x != 0) {
                for x in &mut b[off..] {
                    *x = 0;
                }
                self.escribir_datos(fisico, &b)?;
            }
        }
        Ok(())
    }

    /// Cambia el tamaño de un nodo con mapa. Si hay que liberar mucho, el nodo
    /// se anota como huérfano mientras tanto.
    pub(crate) fn truncar_contenido_interno(&mut self, ino: &mut Inodo, nuevo: u64) -> R<()> {
        let viejo = ino.tamano(self.r.dir_grande);
        if self.es_en_linea(ino) {
            if nuevo == viejo {
                return Ok(());
            }
            if ino.es_directorio() {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
            if nuevo <= self.tamano_maximo() && self.truncar_en_linea(ino, nuevo)? {
                return Ok(());
            }
            self.expandir_archivo_en_linea(ino)?;
        } else if !self.tiene_mapa(ino) {
            if nuevo == viejo {
                return Ok(());
            }
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if nuevo > self.tamano_maximo() {
            return Err(ErrorArchivos::ArchivoGrande);
        }
        if nuevo >= viejo {
            self.ceros_tras_el_fin(ino, nuevo)?;
            ino.poner_tamano(nuevo);
            return Ok(());
        }
        // Achicar solo cambia metadatos: los bytes que quedan en el último
        // bloque después del fin nuevo se limpian cuando el archivo vuelva a
        // crecer (`ceros_tras_el_fin`).
        ino.poner_tamano(nuevo);
        let tb = self.tb as u64;
        let desde = nuevo.div_ceil(tb);
        let tanda = if self.con_extents(ino) && !ino.es_directorio() { PRESUPUESTO_EXTENTS } else { PRESUPUESTO_CLASICO };
        let mut presup = tanda;
        let mut terminado = self.liberar_desde(ino, desde, &mut presup)?;
        if terminado {
            return Ok(());
        }
        let mut anotado = false;
        if !self.huerfanos.en_lista.contains(&ino.num) {
            self.huerfano_agregar(ino)?;
            anotado = true;
        }
        while !terminado {
            self.escribir_inodo(ino)?;
            self.paso_intermedio()?;
            presup = tanda;
            terminado = self.liberar_desde(ino, desde, &mut presup)?;
        }
        if anotado {
            self.huerfano_quitar(ino)?;
        }
        Ok(())
    }

    /// Libera lo que el mapa de un nodo tiene más allá de su tamaño, por tandas
    /// con una confirmación entre ellas: el nodo tiene que estar de huérfano.
    fn liberar_tras_el_fin(&mut self, ino: &mut Inodo) -> R<()> {
        let desde = ino.tamano(self.r.dir_grande).div_ceil(self.tb as u64);
        let tanda = if self.con_extents(ino) && !ino.es_directorio() { PRESUPUESTO_EXTENTS } else { PRESUPUESTO_CLASICO };
        loop {
            let mut presup = tanda;
            if self.liberar_desde(ino, desde, &mut presup)? {
                return Ok(());
            }
            self.escribir_inodo(ino)?;
            self.paso_intermedio()?;
        }
    }

    /// Termina de achicar un huérfano con enlaces: su tamaño ya es el nuevo y
    /// falta liberar lo que le sobra.
    pub(crate) fn terminar_de_liberar(&mut self, n: u32) -> R<()> {
        let mut ino = self.leer_inodo_crudo(n)?;
        if self.tiene_mapa(&ino) {
            self.liberar_tras_el_fin(&mut ino)?;
        }
        self.huerfano_quitar(&mut ino)?;
        self.escribir_inodo(&ino)
    }

    // -----------------------------------------------------------------------
    // Crear y liberar
    // -----------------------------------------------------------------------

    /// Arma un nodo nuevo, lo marca asignado y lo escribe.
    pub(crate) fn crear_nodo_base(
        &mut self,
        padre: u32,
        tipo: TipoNodo,
        permisos: Permisos,
        dueno: u32,
        grupo: u32,
    ) -> R<Inodo> {
        let es_dir = tipo == TipoNodo::Directorio;
        let n = self.asignar_inodo(padre, es_dir)?;
        let mut ino = Inodo::nuevo_vacio(n, self.g.tam_inodo);
        let generacion = self.generacion_nueva(n);
        ino.poner_generacion(generacion);
        ino.poner_modo(modo_desde_tipo(tipo) | (permisos.bits() & 0o7777));
        ino.poner_uid(dueno);
        ino.poner_gid(grupo);
        ino.poner_enlaces(if es_dir { 2 } else { 1 });
        if self.g.tam_inodo > TAM_INODO_BASE {
            let extra = (self.g.tam_inodo - TAM_INODO_BASE).min(32);
            ino.poner_extra_isize(extra & !3);
        }
        let ahora = self.hora;
        ino.poner_acceso(ahora);
        ino.poner_modificacion(ahora);
        ino.poner_cambio(ahora);
        ino.poner_creacion(ahora);
        let con_mapa = matches!(tipo, TipoNodo::Archivo | TipoNodo::Directorio);
        if con_mapa && self.puede_nacer_en_linea(&ino) {
            self.iniciar_archivo_en_linea(&mut ino)?;
        } else if con_mapa && self.r.extents {
            ino.poner_banderas(FLAG_EXTENTS);
            self.ext_iniciar_raiz(&mut ino);
        }
        // Lo que se cumple de las banderas del directorio pasa a lo nuevo.
        let heredadas = self.leer_inodo_crudo(padre)?.banderas() & crate::tramos::CAMBIABLES;
        ino.poner_banderas(ino.banderas() | heredadas);
        self.escribir_inodo(&ino)?;
        Ok(ino)
    }

    /// Libera por completo un nodo sin enlaces: contenido, atributos, lugar en
    /// la lista de huérfanos y número.
    pub(crate) fn liberar_nodo_total(&mut self, ino: &mut Inodo) -> R<()> {
        let era_dir = ino.es_directorio();
        if self.tiene_mapa(ino) {
            // Aunque el tamaño ya sea cero: puede ser un borrado que se cortó
            // a medias, con bloques todavía en el mapa.
            ino.poner_tamano(0);
            self.liberar_tras_el_fin(ino)?;
        } else if self.es_en_linea(ino) {
            for x in ino.bloque_mut().iter_mut() {
                *x = 0;
            }
            ino.poner_tamano(0);
        }
        self.atr_liberar_de_nodo(ino)?;
        self.huerfano_quitar(ino)?;
        ino.poner_enlaces(0);
        ino.poner_tamano(0);
        let ahora = self.hora.segundos.max(1) as u32;
        ino.poner_borrado(ahora);
        self.escribir_inodo(ino)?;
        self.liberar_inodo(ino.num, era_dir)?;
        self.huerfanos.conservados.remove(&ino.num);
        Ok(())
    }

    /// Un atributo de datos en línea (`system.data`) con el valor dado.
    #[allow(dead_code)]
    pub(crate) fn atributo_datos(valor: Vec<u8>) -> Atributo {
        Atributo { indice: 7, nombre: b"data".to_vec(), valor, nodo_valor: 0 }
    }

    /// Hora para marcar modificación y cambio.
    pub(crate) fn marcar_modificado(&self, ino: &mut Inodo) {
        let t: Tiempo = self.hora;
        ino.poner_modificacion(t);
        ino.poner_cambio(t);
    }
}
