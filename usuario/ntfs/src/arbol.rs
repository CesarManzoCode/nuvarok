//! Índices B de NTFS: búsqueda, inserción con división de nodos, borrado y
//! recorrido en orden. Sirven a los directorios (`$I30`, claves `$FILE_NAME`) y
//! a los índices de vista (`$SDH`, `$SII`, `$O`, `$R`).
//!
//! La raíz vive en el atributo `$INDEX_ROOT` del archivo (en memoria, en su
//! modelo `Fichero`; quien llama lo guarda) y los demás nodos son bloques `INDX`
//! de `$INDEX_ALLOCATION`, que se escriben en el aparato al momento.

use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::bytes::*;
use crate::fichero::*;
use crate::formato::*;
use crate::indice::*;
use crate::registro::*;
use crate::volumen::{R, Volumen};

/// Lo que se necesita saber de un índice para operar con él.
#[derive(Clone, Debug)]
pub(crate) struct CtxIndice {
    pub nombre: Vec<u16>,
    pub colacion: u32,
    pub tam_bloque: usize,
    pub unidad_vcn: u64,
}

/// Un nivel del camino de la raíz a un nodo: el nodo y el desplazamiento de la
/// entrada que se eligió en él.
#[derive(Clone, Debug)]
pub(crate) struct Paso {
    pub nodo: NodoIndice,
    pub pos: usize,
}

/// Lo que da una búsqueda por nombre.
#[derive(Clone, Debug)]
pub struct Hallado {
    pub referencia: u64,
    pub clave: Vec<u8>,
}

pub(crate) struct NivelRec {
    nodo: NodoIndice,
    pos: usize,
    bajado: bool,
}

/// Un recorrido en orden de un índice.
pub(crate) struct Recorrido {
    niveles: Vec<NivelRec>,
}

const PROFUNDIDAD_MAXIMA: usize = 64;

impl<B: AparatoBloques> Volumen<B> {
    // ---- Contexto y nodos ------------------------------------------------

    pub(crate) fn ctx_indice(&mut self, f: &Fichero, nombre: &[u16]) -> R<CtxIndice> {
        let i = match f.buscar(TIPO_RAIZ_INDICE, nombre) {
            Some(i) => i,
            None => {
                let d = dano("el archivo no tiene el $INDEX_ROOT del índice", 1, 0);
                return Err(self.corrupto(d, "registro MFT", f.numero));
            }
        };
        let v = match f.atributos[i].valor() {
            Some(v) if v.len() >= 0x20 => v,
            _ => {
                let d = dano("$INDEX_ROOT: residente y de al menos 32 bytes", 0x20, f.atributos[i].tam());
                return Err(self.corrupto(d, "registro MFT", f.numero));
            }
        };
        let colacion = l32(v, 4);
        let tam_bloque = l32(v, 8) as usize;
        if !tam_bloque.is_power_of_two() || !(512..=65536).contains(&tam_bloque) {
            let d = dano("$INDEX_ROOT: tamaño de bloque de índice inválido", 4096, tam_bloque as u64);
            return Err(self.corrupto(d, "registro MFT", f.numero));
        }
        let cl = self.g.bytes_cluster as u64;
        Ok(CtxIndice {
            nombre: nombre.to_vec(),
            colacion,
            tam_bloque,
            unidad_vcn: if tam_bloque as u64 >= cl { cl } else { 512 },
        })
    }

    pub(crate) fn raiz_nodo(&mut self, f: &Fichero, ctx: &CtxIndice) -> R<NodoIndice> {
        let i = f.buscar(TIPO_RAIZ_INDICE, &ctx.nombre).ok_or(ErrorArchivos::NodoInvalido)?;
        let v = f.atributos[i].valor().cloned().unwrap_or_default();
        let n = NodoIndice { buf: v, cab: CAB_RAIZ, vcn: None };
        if let Err(d) = n.validar() {
            return Err(self.corrupto(d, "índice (raíz) del registro", f.numero));
        }
        Ok(n)
    }

    pub(crate) fn leer_bloque(&mut self, f: &Fichero, ctx: &CtxIndice, vcn: u64) -> R<NodoIndice> {
        let i = match f.buscar(TIPO_ASIGNACION_INDICE, &ctx.nombre) {
            Some(i) => i,
            None => {
                let d = dano("el índice tiene subnodos pero no $INDEX_ALLOCATION", 1, 0);
                return Err(self.corrupto(d, "registro MFT", f.numero));
            }
        };
        let off = vcn.checked_mul(ctx.unidad_vcn);
        let tam = ctx.tam_bloque;
        let off = match off {
            Some(o) if o + tam as u64 <= f.atributos[i].tam() => o,
            _ => {
                let d = dano("bloque de índice fuera de $INDEX_ALLOCATION", f.atributos[i].tam(), vcn.saturating_mul(ctx.unidad_vcn));
                return Err(self.corrupto(d, "bloque de índice (VCN)", vcn));
            }
        };
        if let Some(nr) = f.atributos[i].no_res() {
            self.dev.adelantar(&nr.runs, self.g.bytes_cluster as u64, off);
        }
        let mut buf = vec![0u8; tam];
        let n = self.leer_atributo(&f.atributos[i], off, &mut buf)?;
        if n < tam {
            let d = dano("bloque de índice: lectura incompleta", tam as u64, n as u64);
            return Err(self.corrupto(d, "bloque de índice (VCN)", vcn));
        }
        if &buf[0..4] != b"INDX" {
            let d = dano("bloque de índice: la firma no es «INDX»", u32::from_le_bytes(*b"INDX") as u64, l32(&buf, 0) as u64);
            return Err(self.corrupto(d, "bloque de índice (VCN)", vcn));
        }
        let (desp_usa, cant_usa) = (l16(&buf, 4) as usize, l16(&buf, 6) as usize);
        if let Err(d) = quitar_fixups(&mut buf, desp_usa, cant_usa) {
            return Err(self.corrupto(d, "bloque de índice (VCN)", vcn));
        }
        if l64(&buf, 0x10) != vcn {
            let d = dano("bloque de índice: su VCN no es el pedido", vcn, l64(&buf, 0x10));
            return Err(self.corrupto(d, "bloque de índice (VCN)", vcn));
        }
        let nodo = NodoIndice { buf, cab: CAB_BLOQUE, vcn: Some(vcn) };
        if let Err(d) = nodo.validar() {
            return Err(self.corrupto(d, "bloque de índice (VCN)", vcn));
        }
        Ok(nodo)
    }

    /// Escribe un nodo: la raíz en el modelo del archivo (quien llama guarda el
    /// archivo) y un bloque directo en el aparato.
    pub(crate) fn escribir_nodo(&mut self, f: &mut Fichero, ctx: &CtxIndice, nodo: &NodoIndice) -> R<()> {
        match nodo.vcn {
            None => {
                let i = f.buscar(TIPO_RAIZ_INDICE, &ctx.nombre).ok_or(ErrorArchivos::NodoInvalido)?;
                f.atributos[i].datos = Datos::Res(nodo.buf.clone());
                Ok(())
            }
            Some(vcn) => {
                let i = f.buscar(TIPO_ASIGNACION_INDICE, &ctx.nombre).ok_or(ErrorArchivos::NodoInvalido)?;
                let mut b = nodo.buf.clone();
                let usa = l16(&b, 4) as usize;
                let cant = l16(&b, 6) as usize;
                poner_fixups(&mut b, usa, cant);
                let cl = self.g.bytes_cluster as u64;
                let off = vcn * ctx.unidad_vcn;
                let runs = &f.atributos[i].no_res().ok_or(ErrorArchivos::NodoInvalido)?.runs;
                self.dev.escribir_runs(runs, cl, off, &b)
            }
        }
    }

    /// Hasta dónde puede crecer el valor de la raíz sin que el registro base
    /// deje de caber.
    pub(crate) fn limite_valor_raiz(&self, f: &Fichero, ctx: &CtxIndice) -> usize {
        let (_, cap) = espacio_atributos(self.g.tam_registro as usize);
        let raiz = f.buscar(TIPO_RAIZ_INDICE, &ctx.nombre);
        let otros: usize = f.atributos.iter().enumerate().filter(|(i, _)| Some(*i) != raiz).map(|(_, a)| tam_atributo(a)).sum();
        let cabecera = alinear8(0x18 + 2 * ctx.nombre.len());
        cap.saturating_sub(otros).saturating_sub(cabecera) / 8 * 8
    }

    // ---- Búsqueda --------------------------------------------------------

    /// Baja desde la raíz buscando `clave`. Devuelve el camino y si la clave
    /// está en el último nodo (en `pos`); si no, `pos` es donde iría.
    pub(crate) fn descender(&mut self, f: &Fichero, ctx: &CtxIndice, clave: &[u8], ignorar: bool) -> R<(Vec<Paso>, bool)> {
        let mut camino: Vec<Paso> = Vec::new();
        let mut nodo = self.raiz_nodo(f, ctx)?;
        loop {
            let ents = match nodo.entradas() {
                Ok(e) => e,
                Err(d) => return Err(self.corrupto(d, "nodo de índice del registro", f.numero)),
            };
            let mut elegido = *ents.last().unwrap();
            let mut igual = false;
            for e in &ents {
                if e.es_ultima() {
                    elegido = *e;
                    break;
                }
                match comparar_claves(&self.mayus, ctx.colacion, clave, nodo.clave(e), ignorar) {
                    Ordering::Equal => {
                        elegido = *e;
                        igual = true;
                        break;
                    }
                    Ordering::Less => {
                        elegido = *e;
                        break;
                    }
                    Ordering::Greater => {}
                }
            }
            if igual {
                camino.push(Paso { nodo, pos: elegido.off });
                return Ok((camino, true));
            }
            match elegido.sub {
                Some(s) => {
                    if camino.len() >= PROFUNDIDAD_MAXIMA {
                        return Err(self.dano_propio("índice demasiado profundo (¿un ciclo de subnodos?)", f.numero, PROFUNDIDAD_MAXIMA as u64, camino.len() as u64));
                    }
                    camino.push(Paso { nodo, pos: elegido.off });
                    nodo = self.leer_bloque(f, ctx, s)?;
                }
                None => {
                    camino.push(Paso { nodo, pos: elegido.off });
                    return Ok((camino, false));
                }
            }
        }
    }

    fn entrada_en(&self, p: &Paso) -> R<Entrada> {
        analizar_entrada(&p.nodo.buf, p.pos, p.nodo.fin()).map_err(|d| ErrorArchivos::Corrupto { texto: d.texto, numero: p.pos as u64 })
    }

    /// Busca un nombre en el índice `$I30` de un directorio: primero tal cual y,
    /// si no, sin distinguir mayúsculas.
    pub(crate) fn indice_buscar_nombre(&mut self, f: &Fichero, nombre: &[u16]) -> R<Option<Hallado>> {
        let ctx = self.ctx_indice(f, &NOMBRE_I30)?;
        let clave = clave_de_nombre(nombre);
        for ignorar in [false, true] {
            let (camino, hallado) = self.descender(f, &ctx, &clave, ignorar)?;
            if hallado {
                let p = camino.last().unwrap();
                let e = self.entrada_en(p)?;
                return Ok(Some(Hallado {
                    referencia: e.ref_,
                    clave: p.nodo.clave(&e).to_vec(),
                }));
            }
        }
        Ok(None)
    }

    /// Busca una clave exacta en un índice cualquiera; devuelve la entrada.
    pub(crate) fn indice_buscar_clave(&mut self, f: &Fichero, nombre_indice: &[u16], clave: &[u8]) -> R<Option<Vec<u8>>> {
        let ctx = self.ctx_indice(f, nombre_indice)?;
        let (camino, hallado) = self.descender(f, &ctx, clave, false)?;
        if !hallado {
            return Ok(None);
        }
        let p = camino.last().unwrap();
        let e = self.entrada_en(p)?;
        Ok(Some(p.nodo.bytes_entrada(&e).to_vec()))
    }

    // ---- Bloques de índice ----------------------------------------------

    /// Reserva un bloque de índice (agrandando `$INDEX_ALLOCATION` y su mapa de
    /// bits si hace falta) y devuelve su VCN.
    pub(crate) fn bloque_nuevo_indice(&mut self, f: &mut Fichero, ctx: &CtxIndice) -> R<u64> {
        let cl = self.g.bytes_cluster as u64;
        let tam = ctx.tam_bloque as u64;
        let ia = match f.buscar(TIPO_ASIGNACION_INDICE, &ctx.nombre) {
            Some(i) => i,
            None => {
                let a = Atributo {
                    tipo: TIPO_ASIGNACION_INDICE,
                    nombre: ctx.nombre.clone(),
                    banderas: 0,
                    id: 0,
                    indexado: 0,
                    datos: Datos::No(NoRes::default()),
                };
                f.agregar(a)
            }
        };
        let ib = match f.buscar(TIPO_MAPA_BITS, &ctx.nombre) {
            Some(i) => i,
            None => {
                let a = Atributo::residente(TIPO_MAPA_BITS, &ctx.nombre, vec![0u8; 8]);
                f.agregar(a)
            }
        };
        // Los índices se buscan de nuevo porque `agregar` no mueve, pero `buscar` es seguro.
        let ia = f.buscar(TIPO_ASIGNACION_INDICE, &ctx.nombre).unwrap_or(ia);
        let ib = f.buscar(TIPO_MAPA_BITS, &ctx.nombre).unwrap_or(ib);
        let mut bits = {
            let a = f.atributos[ib].clone();
            self.leer_atributo_completo(&a)?
        };
        let total_bloques = f.atributos[ia].tam() / tam;
        let mut libre: Option<u64> = None;
        for b in 0..total_bloques {
            let i = (b / 8) as usize;
            if i >= bits.len() {
                break;
            }
            if bits[i] >> (b % 8) & 1 == 0 {
                libre = Some(b);
                break;
            }
        }
        let bloque = match libre {
            Some(b) => b,
            None => {
                let nuevo_tam = f.atributos[ia].tam() + tam.max(cl);
                self.redimensionar_atributo(f, ia, nuevo_tam, true)?;
                let n_bloques = nuevo_tam / tam;
                let necesarios = alinear((n_bloques + 7) / 8, 8) as usize;
                if bits.len() < necesarios {
                    let ib = f.buscar(TIPO_MAPA_BITS, &ctx.nombre).unwrap();
                    self.redimensionar_atributo(f, ib, necesarios as u64, true)?;
                    bits.resize(necesarios, 0);
                }
                total_bloques
            }
        };
        let ib = f.buscar(TIPO_MAPA_BITS, &ctx.nombre).unwrap();
        self.poner_bit_atributo(f, ib, bloque, true)?;
        Ok(bloque * tam / ctx.unidad_vcn)
    }

    pub(crate) fn liberar_bloque_indice(&mut self, f: &mut Fichero, ctx: &CtxIndice, vcn: u64) -> R<()> {
        let bloque = vcn * ctx.unidad_vcn / ctx.tam_bloque as u64;
        let ib = f.buscar(TIPO_MAPA_BITS, &ctx.nombre).ok_or(ErrorArchivos::NodoInvalido)?;
        self.poner_bit_atributo(f, ib, bloque, false)
    }

    /// Pone o quita un bit de un atributo de mapa de bits del archivo.
    pub(crate) fn poner_bit_atributo(&mut self, f: &mut Fichero, idx: usize, bit: u64, valor: bool) -> R<()> {
        let byte = bit / 8;
        let m = 1u8 << (bit % 8);
        let mut b = [0u8; 1];
        let a = f.atributos[idx].clone();
        if self.leer_atributo(&a, byte, &mut b)? == 0 {
            return Err(self.dano_propio("mapa de bits más corto que el bloque que se marca", bit, a.tam() * 8, bit));
        }
        if valor { b[0] |= m } else { b[0] &= !m }
        self.escribir_atributo(f, idx, byte, &b)?;
        Ok(())
    }

    // ---- Inserción -------------------------------------------------------

    /// Inserta una entrada completa (con su clave) en el índice.
    pub(crate) fn indice_insertar(&mut self, f: &mut Fichero, nombre_indice: &[u16], entrada: Vec<u8>) -> R<()> {
        let ctx = self.ctx_indice(f, nombre_indice)?;
        self.indice_insertar_ctx(f, &ctx, entrada)
    }

    pub(crate) fn indice_insertar_ctx(&mut self, f: &mut Fichero, ctx: &CtxIndice, entrada: Vec<u8>) -> R<()> {
        let clave = entrada[0x10..0x10 + l16(&entrada, 0xA) as usize].to_vec();
        let (mut camino, hallado) = self.descender(f, ctx, &clave, false)?;
        if hallado {
            return Err(ErrorArchivos::YaExiste);
        }
        let nivel = camino.len() - 1;
        self.insertar_en_nivel(f, ctx, &mut camino, nivel, entrada)
    }

    fn insertar_en_nivel(&mut self, f: &mut Fichero, ctx: &CtxIndice, camino: &mut Vec<Paso>, mut nivel: usize, mut entrada: Vec<u8>) -> R<()> {
        loop {
            let raiz = camino[nivel].nodo.es_raiz();
            let limite = if raiz { self.limite_valor_raiz(f, ctx) } else { camino[nivel].nodo.buf.len() };
            let pos = camino[nivel].pos;
            if camino[nivel].nodo.insertar(pos, &entrada, limite) {
                let nodo = camino[nivel].nodo.clone();
                return self.escribir_nodo(f, ctx, &nodo);
            }
            if raiz {
                let nodo = camino[nivel].nodo.clone();
                return self.raiz_a_bloque(f, ctx, nodo, pos, entrada);
            }
            let mediana = self.dividir(f, ctx, &mut camino[nivel].nodo, pos, entrada)?;
            if nivel == 0 {
                return Err(self.dano_propio("división de un nodo sin padre", f.numero, 1, 0));
            }
            nivel -= 1;
            entrada = mediana;
        }
    }

    /// Las entradas de un nodo con `nueva` metida en `pos`, y la última aparte.
    fn juntar_entradas(&mut self, nodo: &NodoIndice, pos: usize, nueva: &[u8]) -> R<(Vec<Vec<u8>>, Vec<u8>)> {
        let ents = nodo.entradas().map_err(|d| ErrorArchivos::Corrupto { texto: d.texto, numero: pos as u64 })?;
        let mut lista: Vec<Vec<u8>> = Vec::with_capacity(ents.len() + 1);
        let mut ultima = Vec::new();
        let mut puesta = false;
        for e in &ents {
            if e.off == pos && !puesta {
                lista.push(nueva.to_vec());
                puesta = true;
            }
            if e.es_ultima() {
                ultima = nodo.bytes_entrada(e).to_vec();
            } else {
                lista.push(nodo.bytes_entrada(e).to_vec());
            }
        }
        if !puesta {
            return Err(self.dano_propio("la posición de inserción no es el comienzo de una entrada", pos as u64, 0, pos as u64));
        }
        Ok((lista, ultima))
    }

    /// Divide un bloque lleno: las entradas menores a un bloque nuevo, la
    /// mediana sube al padre y el resto queda en el bloque. Devuelve la
    /// mediana lista para insertarse en el padre.
    fn dividir(&mut self, f: &mut Fichero, ctx: &CtxIndice, nodo: &mut NodoIndice, pos: usize, entrada: Vec<u8>) -> R<Vec<u8>> {
        let (lista, ultima) = self.juntar_entradas(nodo, pos, &entrada)?;
        if lista.len() < 3 {
            return Err(ErrorArchivos::SinEspacio);
        }
        let total: usize = lista.iter().map(|e| e.len()).sum();
        let mut acum = 0usize;
        let mut m = lista.len() / 2;
        for (i, e) in lista.iter().enumerate() {
            acum += e.len();
            if acum * 2 >= total {
                m = i;
                break;
            }
        }
        let m = m.clamp(1, lista.len() - 2);
        let mediana = lista[m].clone();
        let sub_mediana = if l16(&mediana, 0xC) & ENT_SUBNODO != 0 { Some(l64(&mediana, mediana.len() - 8)) } else { None };
        let sub_ultima = if l16(&ultima, 0xC) & ENT_SUBNODO != 0 { Some(l64(&ultima, ultima.len() - 8)) } else { None };
        let hoja = nodo.es_hoja();
        let vcn_izq = self.bloque_nuevo_indice(f, ctx)?;
        let mut izq = bloque_nuevo(ctx.tam_bloque, vcn_izq, hoja, sub_mediana);
        for e in &lista[..m] {
            let fin_util = izq.fin() - entrada_ultima(sub_mediana).len();
            if !izq.insertar(fin_util, e, izq.buf.len()) {
                return Err(ErrorArchivos::SinEspacio);
            }
        }
        let mut der = bloque_nuevo(ctx.tam_bloque, nodo.vcn.unwrap_or(0), hoja, sub_ultima);
        for e in &lista[m + 1..] {
            let fin_util = der.fin() - entrada_ultima(sub_ultima).len();
            if !der.insertar(fin_util, e, der.buf.len()) {
                return Err(ErrorArchivos::SinEspacio);
            }
        }
        self.escribir_nodo(f, ctx, &izq)?;
        self.escribir_nodo(f, ctx, &der)?;
        *nodo = der;
        Ok(con_subnodo(&mediana, vcn_izq))
    }

    /// La raíz ya no cabe en el registro: todo su contenido (con la entrada
    /// nueva) pasa a un bloque y la raíz queda con una sola entrada que lo apunta.
    fn raiz_a_bloque(&mut self, f: &mut Fichero, ctx: &CtxIndice, raiz: NodoIndice, pos: usize, entrada: Vec<u8>) -> R<()> {
        let (lista, ultima) = self.juntar_entradas(&raiz, pos, &entrada)?;
        let hoja = raiz.es_hoja();
        let sub_ultima = if l16(&ultima, 0xC) & ENT_SUBNODO != 0 { Some(l64(&ultima, ultima.len() - 8)) } else { None };
        let vcn = self.bloque_nuevo_indice(f, ctx)?;
        let mut b = bloque_nuevo(ctx.tam_bloque, vcn, hoja, sub_ultima);
        for e in &lista {
            let fin_util = b.fin() - entrada_ultima(sub_ultima).len();
            if !b.insertar(fin_util, e, b.buf.len()) {
                return Err(ErrorArchivos::NoSoportado);
            }
        }
        self.escribir_nodo(f, ctx, &b)?;
        let mut nueva = raiz.clone();
        nueva.buf.truncate(CAB_RAIZ + 0x10);
        let ult = entrada_ultima(Some(vcn));
        nueva.buf.extend_from_slice(&ult);
        e32(&mut nueva.buf, CAB_RAIZ, 0x10);
        e32(&mut nueva.buf, CAB_RAIZ + 4, 0x10 + ult.len() as u32);
        e32(&mut nueva.buf, CAB_RAIZ + 8, 0x10 + ult.len() as u32);
        nueva.poner_hoja(false);
        self.escribir_nodo(f, ctx, &nueva)
    }

    // ---- Borrado ---------------------------------------------------------

    /// Quita del índice la entrada de la clave dada; devuelve sus bytes.
    pub(crate) fn indice_quitar(&mut self, f: &mut Fichero, nombre_indice: &[u16], clave: &[u8], ignorar: bool) -> R<Option<Vec<u8>>> {
        let ctx = self.ctx_indice(f, nombre_indice)?;
        let (mut camino, hallado) = self.descender(f, &ctx, clave, ignorar)?;
        if !hallado {
            return Ok(None);
        }
        let nivel = camino.len() - 1;
        let e = self.entrada_en(&camino[nivel])?;
        let bytes = camino[nivel].nodo.bytes_entrada(&e).to_vec();
        match e.sub {
            None => {
                camino[nivel].nodo.quitar(e.off, e.largo);
                let nodo = camino[nivel].nodo.clone();
                self.escribir_nodo(f, &ctx, &nodo)?;
                if !nodo.es_raiz() && self.sin_entradas_reales(&nodo)? {
                    self.quitar_nodo_vacio(f, &ctx, &mut camino, nivel)?;
                }
                Ok(Some(bytes))
            }
            Some(sub) => {
                // Entrada de un nodo interno: se cambia por la mayor de su
                // subárbol izquierdo, que se saca de su hoja.
                let mut actual = self.leer_bloque(f, &ctx, sub)?;
                let hoja = loop {
                    let ents = match actual.entradas() {
                        Ok(e) => e,
                        Err(d) => return Err(self.corrupto(d, "nodo de índice del registro", f.numero)),
                    };
                    let ultima = *ents.last().unwrap();
                    match ultima.sub {
                        Some(s) => {
                            if camino.len() > PROFUNDIDAD_MAXIMA {
                                return Err(self.dano_propio("índice demasiado profundo", f.numero, PROFUNDIDAD_MAXIMA as u64, camino.len() as u64));
                            }
                            actual = self.leer_bloque(f, &ctx, s)?;
                        }
                        None => break actual,
                    }
                };
                let mut hoja = hoja;
                let ents = hoja.entradas().map_err(|d| self.corrupto(d, "nodo de índice del registro", f.numero))?;
                if ents.len() < 2 {
                    return Err(self.dano_propio("una hoja de índice sin entradas dentro de un subárbol", f.numero, 1, 0));
                }
                let pred = ents[ents.len() - 2];
                let pred_bytes = hoja.bytes_entrada(&pred).to_vec();
                let pred_clave = hoja.clave(&pred).to_vec();
                hoja.quitar(pred.off, pred.largo);
                self.escribir_nodo(f, &ctx, &hoja)?;
                let quedo_vacia = self.sin_entradas_reales(&hoja)?;
                camino[nivel].nodo.quitar(e.off, e.largo);
                let nueva = con_subnodo(&pred_bytes, sub);
                self.insertar_en_nivel(f, &ctx, &mut camino, nivel, nueva)?;
                if quedo_vacia {
                    let (mut c2, hallada) = self.descender(f, &ctx, &pred_clave, false)?;
                    if !hallada {
                        return Err(self.dano_propio("la entrada que subió de una hoja no se encuentra", f.numero, 1, 0));
                    }
                    let n = c2.len() - 1;
                    let ee = self.entrada_en(&c2[n])?;
                    let mut s = ee.sub;
                    while let Some(v) = s {
                        let nodo = self.leer_bloque(f, &ctx, v)?;
                        let ents = nodo.entradas().map_err(|d| self.corrupto(d, "nodo de índice del registro", f.numero))?;
                        let ult = *ents.last().unwrap();
                        s = ult.sub;
                        c2.push(Paso { nodo, pos: ult.off });
                        if c2.len() > PROFUNDIDAD_MAXIMA {
                            return Err(self.dano_propio("índice demasiado profundo", f.numero, PROFUNDIDAD_MAXIMA as u64, c2.len() as u64));
                        }
                    }
                    let n = c2.len() - 1;
                    // El último nodo es la hoja vacía; su entrada elegida es la última.
                    if n > 0 && c2[n].nodo.es_hoja() && self.sin_entradas_reales(&c2[n].nodo)? {
                        self.quitar_nodo_vacio(f, &ctx, &mut c2, n)?;
                    }
                }
                Ok(Some(bytes))
            }
        }
    }

    fn sin_entradas_reales(&mut self, nodo: &NodoIndice) -> R<bool> {
        let ents = nodo.entradas().map_err(|d| self.corrupto(d, "nodo de índice", nodo.vcn.unwrap_or(0)))?;
        Ok(ents.len() == 1)
    }

    /// Un bloque quedó sin entradas: se libera y se arregla el padre; la clave
    /// que separaba a este bloque de su vecino baja y se vuelve a insertar.
    fn quitar_nodo_vacio(&mut self, f: &mut Fichero, ctx: &CtxIndice, camino: &mut Vec<Paso>, nivel: usize) -> R<()> {
        let x_vcn = camino[nivel].nodo.vcn.ok_or(ErrorArchivos::NodoInvalido)?;
        let p = nivel - 1;
        let ents = camino[p].nodo.entradas().map_err(|d| self.corrupto(d, "nodo de índice", f.numero))?;
        let j = match ents.iter().position(|e| e.off == camino[p].pos) {
            Some(j) => j,
            None => return Err(self.dano_propio("la entrada del padre que apunta al bloque no se encuentra", x_vcn, 1, 0)),
        };
        let ej = ents[j];
        self.liberar_bloque_indice(f, ctx, x_vcn)?;
        let mut reinsertar: Option<Vec<u8>> = None;
        if !ej.es_ultima() {
            reinsertar = Some(sin_subnodo(camino[p].nodo.bytes_entrada(&ej)));
            camino[p].nodo.quitar(ej.off, ej.largo);
        } else if j == 0 {
            camino[p].nodo.quitar(ej.off, ej.largo);
            let u = entrada_ultima(None);
            camino[p].nodo.insertar(ej.off, &u, usize::MAX / 2);
            camino[p].nodo.poner_hoja(true);
        } else {
            let ep = ents[j - 1];
            reinsertar = Some(sin_subnodo(camino[p].nodo.bytes_entrada(&ep)));
            let sub_izq = ep.sub.ok_or(ErrorArchivos::NodoInvalido)?;
            camino[p].nodo.quitar(ep.off, ep.largo);
            camino[p].nodo.quitar(ep.off, ej.largo);
            let u = entrada_ultima(Some(sub_izq));
            camino[p].nodo.insertar(ep.off, &u, usize::MAX / 2);
        }
        let padre = camino[p].nodo.clone();
        self.escribir_nodo(f, ctx, &padre)?;
        let ents2 = padre.entradas().map_err(|d| self.corrupto(d, "nodo de índice", f.numero))?;
        if ents2.len() == 1 && !padre.es_raiz() {
            if padre.es_hoja() {
                camino.truncate(p + 1);
                self.quitar_nodo_vacio(f, ctx, camino, p)?;
            } else {
                // Un nodo interno sin claves: su único hijo ocupa su lugar.
                let hijo = ents2[0].sub.ok_or(ErrorArchivos::NodoInvalido)?;
                let g = p - 1;
                let eg = analizar_entrada(&camino[g].nodo.buf, camino[g].pos, camino[g].nodo.fin())
                    .map_err(|d| self.corrupto(d, "nodo de índice", f.numero))?;
                camino[g].nodo.poner_subnodo(&eg, hijo);
                let abuelo = camino[g].nodo.clone();
                self.escribir_nodo(f, ctx, &abuelo)?;
                let p_vcn = padre.vcn.unwrap_or(0);
                self.liberar_bloque_indice(f, ctx, p_vcn)?;
                camino.truncate(p);
            }
        }
        if let Some(k) = reinsertar {
            self.indice_insertar_ctx(f, ctx, k)?;
        }
        Ok(())
    }

    // ---- Recorrido -------------------------------------------------------

    /// Empieza un recorrido en orden, en la primera entrada o en la primera
    /// mayor que `despues_de`.
    pub(crate) fn iniciar_recorrido(&mut self, f: &Fichero, ctx: &CtxIndice, despues_de: Option<&[u8]>) -> R<Recorrido> {
        let mut niveles: Vec<NivelRec> = Vec::new();
        let mut nodo = self.raiz_nodo(f, ctx)?;
        loop {
            let ents = nodo.entradas().map_err(|d| self.corrupto(d, "nodo de índice del registro", f.numero))?;
            let mut elegido = *ents.last().unwrap();
            for e in &ents {
                if e.es_ultima() {
                    elegido = *e;
                    break;
                }
                match despues_de {
                    None => {
                        elegido = *e;
                        break;
                    }
                    Some(k) => {
                        if comparar_claves(&self.mayus, ctx.colacion, nodo.clave(e), k, false) == Ordering::Greater {
                            elegido = *e;
                            break;
                        }
                    }
                }
            }
            let sub = elegido.sub;
            niveles.push(NivelRec { nodo, pos: elegido.off, bajado: sub.is_some() });
            match sub {
                Some(s) => {
                    if niveles.len() >= PROFUNDIDAD_MAXIMA {
                        return Err(self.dano_propio("índice demasiado profundo", f.numero, PROFUNDIDAD_MAXIMA as u64, niveles.len() as u64));
                    }
                    nodo = self.leer_bloque(f, ctx, s)?;
                }
                None => break,
            }
        }
        Ok(Recorrido { niveles })
    }

    /// La siguiente entrada del recorrido (sus bytes), o `None` al terminar.
    pub(crate) fn siguiente_entrada(&mut self, f: &Fichero, ctx: &CtxIndice, rec: &mut Recorrido) -> R<Option<Vec<u8>>> {
        loop {
            let (e, off_hijo) = {
                let n = match rec.niveles.last() {
                    Some(n) => n,
                    None => return Ok(None),
                };
                let e = analizar_entrada(&n.nodo.buf, n.pos, n.nodo.fin()).map_err(|d| self.corrupto(d, "nodo de índice del registro", f.numero))?;
                (e, if e.sub.is_some() && !n.bajado { e.sub } else { None })
            };
            if let Some(s) = off_hijo {
                if let Some(n) = rec.niveles.last_mut() {
                    n.bajado = true;
                }
                if rec.niveles.len() >= PROFUNDIDAD_MAXIMA {
                    return Err(self.dano_propio("índice demasiado profundo", f.numero, PROFUNDIDAD_MAXIMA as u64, rec.niveles.len() as u64));
                }
                let hijo = self.leer_bloque(f, ctx, s)?;
                let pos = hijo.inicio();
                rec.niveles.push(NivelRec { nodo: hijo, pos, bajado: false });
                continue;
            }
            if e.es_ultima() {
                rec.niveles.pop();
                if rec.niveles.is_empty() {
                    return Ok(None);
                }
                continue;
            }
            let n = rec.niveles.last_mut().unwrap();
            let bytes = n.nodo.buf[e.off..e.off + e.largo].to_vec();
            n.pos += e.largo;
            n.bajado = false;
            return Ok(Some(bytes));
        }
    }

    /// Si el índice no tiene ninguna entrada.
    pub(crate) fn indice_vacio(&mut self, f: &Fichero, nombre: &[u16]) -> R<bool> {
        let ctx = self.ctx_indice(f, nombre)?;
        let mut rec = self.iniciar_recorrido(f, &ctx, None)?;
        Ok(self.siguiente_entrada(f, &ctx, &mut rec)?.is_none())
    }

    // ---- Nombres en los índices de los padres ---------------------------

    /// Pone al día los `$FILE_NAME` del archivo (tiempos, tamaños, atributos) y
    /// las entradas que los copian en los índices de sus directorios padres.
    pub(crate) fn copiar_nombres_a_indices(&mut self, f: &mut Fichero) -> R<()> {
        let tiempos = f.tiempos();
        let std = f.atributos_archivo();
        let es_dir = f.es_directorio();
        let (asignado, real) = if es_dir {
            let t = f.buscar(TIPO_ASIGNACION_INDICE, &NOMBRE_I30).map(|i| f.atributos[i].tam()).unwrap_or(0);
            (t, t)
        } else {
            match f.datos_sin_nombre().map(|i| &f.atributos[i]) {
                Some(a) => match &a.datos {
                    Datos::Res(v) => (0, v.len() as u64),
                    Datos::No(n) => (if a.banderas & (ATR_COMPRIMIDO | ATR_DISPERSO) != 0 { n.comprimido } else { n.asignado }, n.real),
                },
                None => (0, 0),
            }
        };
        let reanalisis = f.etiqueta_reanalisis().unwrap_or(0);
        let banderas = (std & 0xFFFF) | if es_dir { ARCH_DIRECTORIO_INDICE } else { 0 };
        let mut cambios: Vec<(u64, Vec<u8>)> = Vec::new();
        for i in f.todos(TIPO_NOMBRE) {
            if let Some(v) = f.atributos[i].valor_mut() {
                if v.len() < 0x42 {
                    continue;
                }
                let antes = v[8..0x40].to_vec();
                e64(v, 8, tiempos[0]);
                e64(v, 0x10, tiempos[1]);
                e64(v, 0x18, tiempos[2]);
                e64(v, 0x20, tiempos[3]);
                e64(v, 0x28, asignado);
                e64(v, 0x30, real);
                e32(v, 0x38, banderas);
                e32(v, 0x3C, reanalisis);
                if v[8..0x40] != antes[..] {
                    cambios.push((numero_de(l64(v, 0)), v.clone()));
                }
            }
        }
        if cambios.is_empty() {
            return Ok(());
        }
        self.guardar(f)?;
        for (padre, valor) in cambios {
            let mut fp = match self.cargar(padre) {
                Ok(x) => x,
                Err(_) => continue,
            };
            let ctx = match self.ctx_indice(&fp, &NOMBRE_I30) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let (mut camino, hallado) = self.descender(&fp, &ctx, &valor, false)?;
            if !hallado {
                continue;
            }
            let n = camino.len() - 1;
            let e = self.entrada_en(&camino[n])?;
            if e.clave_largo >= 0x40 {
                let o = e.off + 0x10;
                camino[n].nodo.buf[o + 8..o + 0x40].copy_from_slice(&valor[8..0x40]);
                let nodo = camino[n].nodo.clone();
                self.escribir_nodo(&mut fp, &ctx, &nodo)?;
                if nodo.es_raiz() {
                    self.guardar(&mut fp)?;
                }
            }
        }
        Ok(())
    }
}
