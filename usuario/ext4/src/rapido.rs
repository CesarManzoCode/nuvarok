//! Commits rápidos (`fast_commit`): lo que el diario trae en su área final
//! después de la última transacción completa y hay que reproducir al montar.
//!
//! # Dónde está
//!
//! Los últimos `s_num_fc_blks` bloques del diario (256 si el campo vale cero)
//! son el área rápida; la primera posición de esa área es el bloque
//! `largo − bloques + 1` (el anterior no lo usa nadie). El registro normal
//! llega hasta `largo − bloques`.
//!
//! # Qué trae
//!
//! Una cadena de etiquetas `(tipo u16, largo u16, valor)` en little endian,
//! que cruza de un bloque al siguiente. Cada commit rápido empieza con
//! `HEAD { características u32 = 0, tid u32 }` y termina con
//! `TAIL { tid u32, suma u32 }`. La suma es un crc32c crudo, con semilla cero,
//! de todas las etiquetas del commit (con su encabezado de 4 bytes) hasta el
//! campo `tid` del `TAIL` inclusive; se reinicia en cada `HEAD`. Un tipo cero
//! o desconocido termina la cadena. Solo valen los commits completos cuyo
//! `tid` es el que sigue a la última transacción del registro normal; lo que
//! viene después de un commit incompleto o con otra suma no se aplica.
//!
//! | tipo | etiqueta | valor |
//! |------|----------|-------|
//! | 1 | `ADD_RANGE` | nodo u32, extent (12 bytes: bloque lógico u32, largo u16 — más de 32768 es «sin iniciar» —, bloque físico alto u16 y bajo u32) |
//! | 2 | `DEL_RANGE` | nodo u32, bloque lógico u32, cantidad u32 |
//! | 3 / 4 / 5 | `CREAT` / `LINK` / `UNLINK` | directorio u32, nodo u32, nombre |
//! | 6 | `INODE` | nodo u32, nodo crudo (128 bytes más los extra) |
//! | 7 | `PAD` | relleno |
//! | 8 | `TAIL` | tid u32, suma u32 |
//! | 9 | `HEAD` | características u32, tid u32 |
//!
//! # Cómo se reproduce
//!
//! - `INODE`: copia los campos del nodo salvo `i_block`, que se conserva (el
//!   mapa lo arman los `ADD_RANGE`/`DEL_RANGE`). Si el nodo es de extents y
//!   no tiene árbol, se arma uno vacío; si es de datos en línea o un enlace
//!   simbólico rápido, `i_block` se copia. Un nodo que estaba libre se toma
//!   (mapa de bits, contadores, tabla de nodos en ceros si hacía falta). Los
//!   archivos regulares se recortan al tamaño nuevo.
//! - `ADD_RANGE` / `DEL_RANGE`: cambian el mapa del nodo; los bloques que
//!   dejan de estar mapeados se liberan y los nuevos se marcan usados.
//! - `CREAT` / `LINK` / `UNLINK`: agregan o quitan la entrada del directorio.
//!   Un directorio nuevo recibe sus `.` y `..`. Los conteos de enlaces
//!   vienen solo de las etiquetas `INODE`.
//! - Al final, los nodos tocados que quedaron sin enlaces se liberan por
//!   completo y a los demás se les recalcula `i_blocks` del mapa.
//!
//! Los bloques que hacen falta para el mapa o los nombres salen de lo libre y
//! de lo que la propia reproducción liberó, nunca de los que un `ADD_RANGE`
//! nombra. Todo lo que se pone en ellos son metadatos y va por el diario, así
//! que un corte antes de confirmar deja intacto lo que tenían.
//!
//! Todo se arma en la transacción del volumen: con escritura se confirma de
//! una vez y recién entonces se invalida el área rápida; en solo lectura
//! queda en la superposición en memoria, sin escribir nada.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::crc::crc32c;
use crate::diario::{Diario, TOPE_SUPERPOSICION};
use crate::directorio::ClaseBloque;
use crate::extents::{Ext, Mapeo};
use crate::formato::*;
use crate::volumen::{R, Volumen};

const T_AGREGAR: u16 = 1;
const T_BORRAR: u16 = 2;
const T_CREAR: u16 = 3;
const T_ENLAZAR: u16 = 4;
const T_DESENLAZAR: u16 = 5;
const T_NODO: u16 = 6;
const T_RELLENO: u16 = 7;
const T_COLA: u16 = 8;
const T_CABEZA: u16 = 9;

/// Una operación de un commit rápido ya validado.
#[derive(Clone, Debug)]
pub(crate) enum OpRapida {
    Rango { nodo: u32, lb: u32, largo: u32, pb: u64, sin_iniciar: bool },
    Borrar { nodo: u32, lb: u32, largo: u32 },
    Crear { padre: u32, nodo: u32, nombre: Vec<u8> },
    Enlazar { padre: u32, nodo: u32, nombre: Vec<u8> },
    Desenlazar { padre: u32, nodo: u32, nombre: Vec<u8> },
    Nodo { nodo: u32, crudo: Vec<u8> },
}

/// Lo que se leyó del área rápida.
pub(crate) struct LecturaRapida {
    pub ops: Vec<OpRapida>,
    /// Commits completos y válidos.
    pub commits: u32,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Lee el área rápida del diario y devuelve las operaciones de los
    /// commits completos que traen el `tid` esperado. No escribe nada.
    pub(crate) fn leer_area_rapida(&mut self, d: &Diario, tid: u32) -> R<LecturaRapida> {
        let (ini, n) = match d.area_rapida() {
            Some(x) => x,
            None => return Ok(LecturaRapida { ops: Vec::new(), commits: 0 }),
        };
        let tb = self.tb;
        let mut area = vec![0u8; n as usize * tb];
        for k in 0..n as usize {
            self.leer_bloque_diario(d, ini + k as u32, &mut area[k * tb..(k + 1) * tb])?;
        }
        let mut ops: Vec<OpRapida> = Vec::new();
        let mut pendientes: Vec<OpRapida> = Vec::new();
        let mut commits = 0u32;
        let mut dentro = false;
        let mut suma = 0u32;
        let mut pos = 0usize;
        while pos + 4 <= area.len() {
            let tipo = l16(&area, pos);
            let largo = l16(&area, pos + 2) as usize;
            if tipo == 0 || tipo > T_CABEZA || pos + 4 + largo > area.len() {
                break;
            }
            let v = &area[pos + 4..pos + 4 + largo];
            let entero = &area[pos..pos + 4 + largo];
            match tipo {
                T_CABEZA => {
                    if largo < 8 || l32(v, 0) != 0 || l32(v, 4) != tid {
                        break;
                    }
                    dentro = true;
                    pendientes.clear();
                    suma = crc32c(0, entero);
                }
                _ if !dentro => break,
                T_COLA => {
                    if largo < 8 {
                        break;
                    }
                    let calculada = crc32c(suma, &area[pos..pos + 8]);
                    if l32(v, 0) != tid || l32(v, 4) != calculada {
                        break;
                    }
                    ops.append(&mut pendientes);
                    commits += 1;
                    dentro = false;
                    suma = 0;
                }
                T_RELLENO => {
                    suma = crc32c(suma, entero);
                }
                T_AGREGAR => {
                    if largo != 16 {
                        break;
                    }
                    let nodo = l32(v, 0);
                    let lb = l32(v, 4);
                    let crudo = l16(v, 8) as u32;
                    let (largo_ext, sin_iniciar) = if crudo > 32768 { (crudo - 32768, true) } else { (crudo, false) };
                    let pb = l32(v, 12) as u64 | ((l16(v, 10) as u64) << 32);
                    pendientes.push(OpRapida::Rango { nodo, lb, largo: largo_ext, pb, sin_iniciar });
                    suma = crc32c(suma, entero);
                }
                T_BORRAR => {
                    if largo != 12 {
                        break;
                    }
                    pendientes.push(OpRapida::Borrar { nodo: l32(v, 0), lb: l32(v, 4), largo: l32(v, 8) });
                    suma = crc32c(suma, entero);
                }
                T_CREAR | T_ENLAZAR | T_DESENLAZAR => {
                    if largo < 9 {
                        break;
                    }
                    let padre = l32(v, 0);
                    let nodo = l32(v, 4);
                    let nombre = v[8..].to_vec();
                    pendientes.push(match tipo {
                        T_CREAR => OpRapida::Crear { padre, nodo, nombre },
                        T_ENLAZAR => OpRapida::Enlazar { padre, nodo, nombre },
                        _ => OpRapida::Desenlazar { padre, nodo, nombre },
                    });
                    suma = crc32c(suma, entero);
                }
                T_NODO => {
                    if largo < 4 + TAM_INODO_BASE {
                        break;
                    }
                    pendientes.push(OpRapida::Nodo { nodo: l32(v, 0), crudo: v[4..].to_vec() });
                    suma = crc32c(suma, entero);
                }
                _ => break,
            }
            pos += 4 + largo;
        }
        Ok(LecturaRapida { ops, commits })
    }

    /// Reproduce un commit rápido ya leído sobre el volumen montado (el
    /// diario lo maneja quien llama). Todo queda en la transacción en curso.
    /// Con `solo_memoria` (montaje de solo lectura) el resultado pasa a la
    /// superposición en memoria y el medio no se toca.
    pub(crate) fn reproducir_rapido(&mut self, ops: &[OpRapida], solo_memoria: bool) -> R<u32> {
        let era_solo_lectura = self.solo_lectura;
        let snap = self.instantanea();
        self.solo_lectura = false;
        self.uso_interno = true;
        self.solo_memoria = solo_memoria;
        // Los bloques que el commit da a sus archivos no se asignan para otra
        // cosa (un nodo de extents, un directorio que crece), aunque el mapa de
        // bits todavía los dé por libres: tendrían dos dueños.
        for op in ops {
            if let OpRapida::Rango { largo, pb, .. } = op
                && *largo > 0
            {
                self.anotar_liberados(*pb, *largo as u64);
            }
        }
        let r = self.aplicar_rapido(ops);
        self.uso_interno = false;
        self.solo_memoria = false;
        self.solo_lectura = era_solo_lectura;
        match r {
            Ok(n) => {
                if solo_memoria {
                    let sucios = core::mem::take(&mut self.sucios);
                    for (b, d) in sucios {
                        self.superposicion.insert(b, d);
                    }
                    self.liberados.clear();
                    self.revocados.clear();
                    self.deshacer = None;
                    self.cache.limpiar();
                    if self.superposicion.len() * self.tb > TOPE_SUPERPOSICION {
                        return Err(ErrorArchivos::NoSoportado);
                    }
                }
                Ok(n)
            }
            Err(e) => {
                // Nada de lo hecho llega al medio: se descarta.
                self.sucios.clear();
                self.liberados.clear();
                self.revocados.clear();
                self.deshacer = None;
                self.cache.limpiar();
                self.revertir(None, snap);
                Err(e)
            }
        }
    }

    fn aplicar_rapido(&mut self, ops: &[OpRapida]) -> R<u32> {
        let mut tocados: BTreeSet<u32> = BTreeSet::new();
        for op in ops {
            match op {
                OpRapida::Nodo { nodo, crudo } => self.fc_nodo(*nodo, crudo, &mut tocados)?,
                OpRapida::Rango { nodo, lb, largo, pb, sin_iniciar } => {
                    if *largo == 0 {
                        continue;
                    }
                    self.fc_rango(*nodo, *lb as u64, *largo as u64, Some((*pb, *sin_iniciar)), &mut tocados)?;
                }
                OpRapida::Borrar { nodo, lb, largo } => {
                    if *largo == 0 {
                        continue;
                    }
                    self.fc_rango(*nodo, *lb as u64, *largo as u64, None, &mut tocados)?;
                }
                OpRapida::Crear { padre, nodo, nombre } => self.fc_crear(*padre, *nodo, nombre, true)?,
                OpRapida::Enlazar { padre, nodo, nombre } => self.fc_crear(*padre, *nodo, nombre, false)?,
                OpRapida::Desenlazar { padre, nodo, nombre } => {
                    let mut p = self.fc_nodo_vivo(*padre, "el directorio de un UNLINK")?;
                    if !p.es_directorio() {
                        return Err(self.dano("commit rápido: el padre de un UNLINK no es un directorio", *padre as u64, 0, 0));
                    }
                    match self.dir_quitar(&mut p, nombre) {
                        Ok(_) => {
                            self.escribir_inodo(&p)?;
                        }
                        Err(ErrorArchivos::NoExiste) => {}
                        Err(e) => return Err(e),
                    }
                    tocados.insert(*nodo);
                }
            }
        }
        // Cierre: nodos sin enlaces se liberan; los demás se recuentan.
        let lista: Vec<u32> = tocados.into_iter().collect();
        for n in lista {
            if !self.inodo_asignado(n)? {
                continue;
            }
            let mut ino = self.leer_inodo_crudo(n)?;
            if ino.enlaces() == 0 {
                self.liberar_nodo_total(&mut ino)?;
                self.escribir_inodo(&ino)?;
                continue;
            }
            if self.con_extents(&ino) && !self.es_en_linea(&ino) {
                self.fc_recalcular_bloques(&mut ino)?;
                self.escribir_inodo(&ino)?;
            }
        }
        Ok(ops.len() as u32)
    }

    fn fc_nodo_vivo(&mut self, n: u32, que: &str) -> R<Inodo> {
        if n == 0 || n > self.g.inodos || !self.inodo_asignado(n)? {
            return Err(self.dano_texto(
                "commit rápido sobre un nodo que no está en uso",
                n as u64,
                format!("{}: el nodo {} está libre o fuera del volumen", que, n),
            ));
        }
        self.leer_inodo_crudo(n)
    }

    fn fc_nodo(&mut self, n: u32, crudo: &[u8], tocados: &mut BTreeSet<u32>) -> R<()> {
        if n == 0 || n > self.g.inodos {
            return Err(self.dano("commit rápido: nodo fuera del volumen", n as u64, self.g.inodos as u64, n as u64));
        }
        let tam = self.g.tam_inodo;
        let usado = self.inodo_asignado(n)?;
        let enlaces = l16(crudo, ino::ENLACES);
        if !usado && enlaces == 0 {
            return Ok(());
        }
        let mut ino = if usado { self.leer_inodo_crudo(n)? } else { Inodo::nuevo_vacio(n, tam) };
        let hasta = crudo.len().min(tam);
        let i_block_previo = ino.b[ino::BLOQUE..ino::BLOQUE + ino::LARGO_BLOQUE].to_vec();
        ino.b[..ino::BLOQUE].copy_from_slice(&crudo[..ino::BLOQUE]);
        if hasta > ino::GENERACION {
            ino.b[ino::GENERACION..hasta].copy_from_slice(&crudo[ino::GENERACION..hasta]);
        }
        ino.b[ino::BLOQUE..ino::BLOQUE + ino::LARGO_BLOQUE].copy_from_slice(&i_block_previo);
        let i_block_crudo = if crudo.len() >= ino::BLOQUE + ino::LARGO_BLOQUE {
            Some(&crudo[ino::BLOQUE..ino::BLOQUE + ino::LARGO_BLOQUE])
        } else {
            None
        };
        let banderas = ino.banderas();
        if banderas & FLAG_EXTENTS != 0 {
            if l16(ino.bloque(), 0) != MAGIA_EXTENTS {
                self.ext_iniciar_raiz(&mut ino);
            }
        } else if banderas & FLAG_DATOS_EN_LINEA != 0 || (ino.es_enlace() && ino.bloques_crudo(self.r.enorme) == 0) {
            if let Some(b) = i_block_crudo {
                ino.bloque_mut().copy_from_slice(b);
            }
        }
        if !usado {
            self.marcar_inodo_usado(n, ino.es_directorio())?;
        }
        if ino.es_regular() && ino.tiene_bandera(FLAG_EXTENTS) && ino.enlaces() > 0 {
            // El tamaño nuevo puede ser menor: lo que sobra se libera.
            let desde = ino.tamano(self.r.dir_grande).div_ceil(self.tb as u64);
            let mut presup = i64::MAX / 2;
            self.liberar_desde(&mut ino, desde, &mut presup)?;
        }
        self.escribir_inodo(&ino)?;
        tocados.insert(n);
        Ok(())
    }

    /// Cambia el mapa de un nodo: el rango `[lb, lb + largo)` pasa a apuntar
    /// a `nuevo` (bloque físico, sin iniciar) o queda sin mapa.
    fn fc_rango(&mut self, n: u32, lb: u64, largo: u64, nuevo: Option<(u64, bool)>, tocados: &mut BTreeSet<u32>) -> R<()> {
        let mut ino = self.fc_nodo_vivo(n, "un rango de bloques")?;
        if !ino.tiene_bandera(FLAG_EXTENTS) || self.es_en_linea(&ino) {
            return Err(self.dano("commit rápido: un rango de bloques en un nodo sin extents", n as u64, FLAG_EXTENTS as u64, ino.banderas() as u64));
        }
        let fin_total = (1u64 << 32) - 1;
        if lb >= fin_total {
            return Err(self.dano("commit rápido: bloque lógico fuera de rango", n as u64, fin_total, lb));
        }
        let a = lb;
        let z = (lb + largo).min(fin_total);
        let largo = z - a;
        if let Some((pb, _)) = nuevo {
            self.marcar_bloques_usados(pb, largo)?;
        }
        let actuales = self.ext_listar(&ino)?;
        let mut resultado: Vec<Ext> = Vec::with_capacity(actuales.len() + 2);
        let mut a_liberar: Vec<(u64, u64)> = Vec::new();
        for e in actuales {
            if e.fin() <= a || e.lb as u64 >= z {
                resultado.push(e);
                continue;
            }
            if (e.lb as u64) < a {
                resultado.push(Ext { lb: e.lb, largo: (a - e.lb as u64) as u32, pb: e.pb, sin_iniciar: e.sin_iniciar });
            }
            if e.fin() > z {
                let desp = z - e.lb as u64;
                resultado.push(Ext { lb: z as u32, largo: (e.fin() - z) as u32, pb: e.pb + desp, sin_iniciar: e.sin_iniciar });
            }
            let s = a.max(e.lb as u64);
            let f = z.min(e.fin());
            a_liberar.push((e.pb + (s - e.lb as u64), f - s));
        }
        if let Some((pb, si)) = nuevo {
            resultado.push(Ext { lb: a as u32, largo: largo as u32, pb, sin_iniciar: si });
        }
        resultado.sort_by_key(|e| e.lb);
        // Los bloques que dejan de estar mapeados se liberan, salvo los que el
        // mapa nuevo vuelve a usar.
        let mut seguir: Vec<(u64, u64)> = Vec::new();
        for (p, c) in a_liberar {
            let mut trozos = vec![(p, p + c)];
            for e in resultado.iter() {
                let (ei, ef) = (e.pb, e.pb + e.largo as u64);
                let mut siguientes = Vec::new();
                for (ti, tf) in trozos {
                    if ef <= ti || ei >= tf {
                        siguientes.push((ti, tf));
                    } else {
                        if ti < ei {
                            siguientes.push((ti, ei));
                        }
                        if ef < tf {
                            siguientes.push((ef, tf));
                        }
                    }
                }
                trozos = siguientes;
            }
            for (ti, tf) in trozos {
                seguir.push((ti, tf - ti));
            }
        }
        // Se rearma el árbol de extents: se sueltan sus bloques internos y se
        // vuelve a insertar todo.
        let internos = self.ext_bloques_arbol(&ino)?;
        for b in internos {
            self.liberar_bloques(b, 1, true)?;
        }
        for (p, c) in seguir {
            self.liberar_bloques(p, c, false)?;
        }
        self.ext_iniciar_raiz(&mut ino);
        ino.poner_bloques_crudo(0, self.r.enorme);
        for e in resultado {
            self.ext_insertar(&mut ino, e)?;
        }
        self.fc_recalcular_bloques(&mut ino)?;
        self.escribir_inodo(&ino)?;
        tocados.insert(n);
        Ok(())
    }

    /// `i_blocks` según el mapa: datos más bloques del árbol.
    fn fc_recalcular_bloques(&mut self, ino: &mut Inodo) -> R<()> {
        let datos: u64 = self.ext_listar(ino)?.iter().map(|e| e.largo as u64).sum();
        let arbol = self.ext_bloques_arbol(ino)?.len() as u64;
        ino.poner_bloques_crudo(0, self.r.enorme);
        self.ajustar_bloques(ino, (datos + arbol) as i64);
        Ok(())
    }

    fn fc_crear(&mut self, padre: u32, n: u32, nombre: &[u8], nuevo: bool) -> R<()> {
        let mut p = self.fc_nodo_vivo(padre, "el directorio de un nombre nuevo")?;
        if !p.es_directorio() {
            return Err(self.dano("commit rápido: el padre de un nombre no es un directorio", padre as u64, 0, 0));
        }
        let mut hijo = self.fc_nodo_vivo(n, "el nodo de un nombre nuevo")?;
        let tipo = match hijo.tipo() {
            Some(t) => t,
            None => return Err(self.dano("commit rápido: nodo de tipo desconocido", n as u64, 0, hijo.modo() as u64)),
        };
        match self.dir_buscar(&p, nombre)? {
            Some((existente, _)) if existente == n => {}
            Some((existente, _)) => {
                return Err(self.dano_texto(
                    "commit rápido: el nombre ya existe con otro nodo",
                    padre as u64,
                    format!("el nombre {:?} del directorio {} apunta al nodo {} y el commit lo quiere en el {}", String::from_utf8_lossy(nombre), padre, existente, n),
                ));
            }
            None => {
                let ft = self.ft_de(tipo);
                self.dir_agregar(&mut p, nombre, n, ft)?;
                self.escribir_inodo(&p)?;
            }
        }
        if nuevo && hijo.es_directorio() {
            self.fc_iniciar_directorio(&mut hijo, padre)?;
            self.escribir_inodo(&hijo)?;
        }
        Ok(())
    }

    /// Un directorio creado por un commit rápido recibe sus `.` y `..`.
    fn fc_iniciar_directorio(&mut self, dir: &mut Inodo, padre: u32) -> R<()> {
        if self.es_en_linea(dir) {
            return self.dir_iniciar_en_linea(dir, padre);
        }
        if !dir.tiene_bandera(FLAG_EXTENTS) {
            return Err(self.dano("commit rápido: directorio nuevo sin extents", dir.num as u64, FLAG_EXTENTS as u64, dir.banderas() as u64));
        }
        let pb = match self.mapear(dir, 0, 1)? {
            Mapeo::Mapeado { fisico, .. } => fisico,
            Mapeo::Hueco { .. } => {
                dir.poner_tamano(0);
                self.dir_agregar_bloque(dir)?.1
            }
        };
        let mut d = self.hoja_vacia();
        let lim = self.limite_hoja();
        crate::directorio::poner_ent(&mut d, 0, dir.num, 12, b".", FT_DIRECTORIO, self.tb);
        crate::directorio::poner_ent(&mut d, 12, padre, lim - 12, b"..", FT_DIRECTORIO, self.tb);
        self.dir_guardar(dir, pb, d, ClaseBloque::Hoja);
        if dir.tamano(self.r.dir_grande) < self.tb as u64 {
            dir.poner_tamano(self.tb as u64);
        }
        Ok(())
    }

    /// Con escritura: confirma lo reproducido, deja el superbloque del diario
    /// vacío y con la secuencia nueva, e invalida el área rápida para que no
    /// se vuelva a reproducir.
    pub(crate) fn cerrar_rapido_escritura(&mut self) -> R<()> {
        self.confirmar()?;
        let mut d = match self.diario.take() {
            Some(d) => d,
            None => return Ok(()),
        };
        let r = self.cerrar_rapido_con(&mut d);
        self.diario = Some(d);
        r
    }

    fn cerrar_rapido_con(&mut self, d: &mut Diario) -> R<()> {
        let tid = d.fc_tid.take();
        if d.inicio == 0 {
            // Nada se confirmó en el registro: el superbloque retenido se
            // escribe ahora, ya con la secuencia que sigue al commit rápido.
            if let Some(t) = tid {
                d.secuencia = t.wrapping_add(1);
            }
            self.escribir_sb_diario(d)?;
            self.io_vaciar()?;
        }
        d.sb_retenido = false;
        d.sb_pendiente = false;
        if let Some((ini, _)) = d.area_rapida() {
            let ceros = vec![0u8; self.tb];
            self.escribir_bloque_diario(d, ini, &ceros)?;
            self.io_vaciar()?;
        }
        Ok(())
    }
}
