//! Las listas de referencia de H.264 (8.2.4) y las marcas de las referencias
//! (8.2.5), con cuadros y con campos.

use alloc::vec::Vec;

use super::h264_cab::{ABAJO, ARRIBA, CUADRO, Marca, Rebanada};

/// Una imagen decodificada, con lo que hace falta para ordenarla. Las marcas
/// son máscaras de campos: un cuadro tiene las dos.
#[derive(Clone, Copy, Default)]
pub struct Referencia {
    pub frame_num: u32,
    pub poc: [i32; 2],
    /// Los campos ya decodificados.
    pub campos: u8,
    pub corta: u8,
    pub larga: u8,
    pub indice_largo: u32,
}

/// La imagen que se está decodificando.
#[derive(Clone, Copy)]
pub struct Actual {
    pub campo: u8,
    pub frame_num: u32,
    pub max_frame_num: u32,
    pub poc: [i32; 2],
}

impl Actual {
    fn pic_num(&self) -> i64 {
        if self.campo == CUADRO { i64::from(self.frame_num) } else { 2 * i64::from(self.frame_num) + 1 }
    }

    fn max_pic_num(&self) -> i64 {
        i64::from(self.max_frame_num) * if self.campo == CUADRO { 1 } else { 2 }
    }

    /// `FrameNumWrap` de una referencia de corto plazo.
    fn envuelto(&self, r: &Referencia) -> i64 {
        let n = i64::from(r.frame_num);
        if r.frame_num > self.frame_num { n - i64::from(self.max_frame_num) } else { n }
    }

    /// `PicNum` del cuadro o del campo `paridad` de `r`.
    fn numero(&self, r: &Referencia, paridad: u8) -> i64 {
        let w = self.envuelto(r);
        if self.campo == CUADRO { w } else { 2 * w + i64::from(paridad == self.campo) }
    }

    /// `LongTermPicNum`.
    fn numero_largo(&self, r: &Referencia, paridad: u8) -> i64 {
        let i = i64::from(r.indice_largo);
        if self.campo == CUADRO { i } else { 2 * i + i64::from(paridad == self.campo) }
    }

    fn contraria(&self) -> u8 {
        CUADRO ^ self.campo
    }
}

/// Una entrada de una lista: cuál referencia y qué parte (`CUADRO` o un campo).
pub type Entrada = (usize, u8);

/// El orden de salida de una entrada de la lista de cuadros (8.2.4.2.4).
fn poc_de(r: &Referencia, mascara: u8) -> i32 {
    match mascara {
        ARRIBA => r.poc[0],
        ABAJO => r.poc[1],
        _ => r.poc[0].min(r.poc[1]),
    }
}

/// De una lista de cuadros a una de campos, alternando paridades desde la
/// propia (8.2.4.2.5).
fn alternar(cuadros: &[usize], mascara: impl Fn(usize) -> u8, a: &Actual, salida: &mut Vec<Entrada>) {
    let paridades = [a.campo, a.contraria()];
    let mut desde = [0usize, 0];
    let mut turno = 0;
    loop {
        let siguiente = |desde: &mut [usize; 2], cual: usize| -> Option<usize> {
            while let Some(&i) = cuadros.get(desde[cual]) {
                desde[cual] += 1;
                if mascara(i) & paridades[cual] != 0 {
                    return Some(i);
                }
            }
            None
        };
        match siguiente(&mut desde, turno) {
            Some(i) => salida.push((i, paridades[turno])),
            None => {
                // Se acabó una paridad: lo que quede de la otra, en orden.
                let otra = 1 - turno;
                while let Some(i) = siguiente(&mut desde, otra) {
                    salida.push((i, paridades[otra]));
                }
                return;
            }
        }
        turno = 1 - turno;
    }
}

/// Las listas iniciales: una para P, dos para B (8.2.4.2).
pub fn iniciales(refs: &[Referencia], a: &Actual, es_b: bool) -> [Vec<Entrada>; 2] {
    let campos = a.campo != CUADRO;
    // En cuadros cuentan los que tienen los dos campos marcados.
    let vale = |m: u8| if campos { m != 0 } else { m == CUADRO };
    let cortas: Vec<usize> = (0..refs.len()).filter(|&i| refs.get(i).is_some_and(|r| vale(r.corta))).collect();
    let mut largas: Vec<usize> = (0..refs.len()).filter(|&i| refs.get(i).is_some_and(|r| vale(r.larga))).collect();
    largas.sort_by_key(|&i| refs.get(i).map_or(0, |r| r.indice_largo));
    let poc = |i: usize| refs.get(i).map_or(0, |r| poc_de(r, if campos { r.corta } else { CUADRO }));
    let actual = match a.campo {
        ARRIBA => a.poc[0],
        ABAJO => a.poc[1],
        _ => a.poc[0].min(a.poc[1]),
    };
    let ordenes: [Vec<usize>; 2] = if es_b {
        // En campos el que tiene el mismo orden va con los anteriores.
        let antes = |i: usize| if campos { poc(i) <= actual } else { poc(i) < actual };
        let mut menores: Vec<usize> = cortas.iter().copied().filter(|&i| antes(i)).collect();
        let mut mayores: Vec<usize> = cortas.iter().copied().filter(|&i| !antes(i)).collect();
        menores.sort_by_key(|&i| core::cmp::Reverse(poc(i)));
        mayores.sort_by_key(|&i| poc(i));
        let l0 = menores.iter().chain(&mayores).copied().collect();
        let l1 = mayores.iter().chain(&menores).copied().collect();
        [l0, l1]
    } else {
        let mut l0 = cortas.clone();
        l0.sort_by_key(|&i| core::cmp::Reverse(refs.get(i).map_or(0, |r| a.envuelto(r))));
        [l0, Vec::new()]
    };
    let mut listas: [Vec<Entrada>; 2] = [Vec::new(), Vec::new()];
    for (n, (salida, cuadros)) in listas.iter_mut().zip(&ordenes).enumerate() {
        if n == 1 && !es_b {
            break;
        }
        if campos {
            alternar(cuadros, |i| refs.get(i).map_or(0, |r| r.corta), a, salida);
            alternar(&largas, |i| refs.get(i).map_or(0, |r| r.larga), a, salida);
        } else {
            salida.extend(cuadros.iter().chain(&largas).map(|&i| (i, CUADRO)));
        }
    }
    if es_b && listas[1].len() > 1 && listas[0] == listas[1] {
        listas[1].swap(0, 1);
    }
    listas
}

/// Deja la lista con `activos` entradas y le aplica los cambios de la rebanada
/// (8.2.4.3). Las entradas sin referencia quedan en `None`.
pub fn modificar(
    lista: &[Entrada],
    cambios: &[(u32, u32)],
    activos: u32,
    refs: &[Referencia],
    a: &Actual,
) -> Vec<Option<Entrada>> {
    let n = activos.min(32) as usize;
    let mut salida: Vec<Option<Entrada>> = lista.iter().take(n).map(|&e| Some(e)).collect();
    salida.resize(n, None);
    if cambios.is_empty() {
        return salida;
    }
    let mut previsto = a.pic_num();
    let maximo = a.max_pic_num();
    let partes: &[u8] = if a.campo == CUADRO { &[CUADRO] } else { &[ARRIBA, ABAJO] };
    let mut puesto = 0;
    for &(op, valor) in cambios {
        if puesto >= n {
            break;
        }
        let buscado = if op == 2 {
            partes.iter().find_map(|&p| {
                (0..refs.len())
                    .find(|&i| {
                        refs.get(i).is_some_and(|r| r.larga & p == p && a.numero_largo(r, p) == i64::from(valor))
                    })
                    .map(|i| (i, p))
            })
        } else {
            let d = i64::from(valor) + 1;
            let mut sin_vuelta = if op == 0 { previsto - d } else { previsto + d };
            if sin_vuelta < 0 {
                sin_vuelta += maximo;
            } else if sin_vuelta >= maximo {
                sin_vuelta -= maximo;
            }
            previsto = sin_vuelta;
            let numero = if sin_vuelta > a.pic_num() { sin_vuelta - maximo } else { sin_vuelta };
            partes.iter().find_map(|&p| {
                (0..refs.len())
                    .find(|&i| refs.get(i).is_some_and(|r| r.corta & p == p && a.numero(r, p) == numero))
                    .map(|i| (i, p))
            })
        };
        let Some(e) = buscado else { continue };
        // Entra en su sitio, lo demás se corre y su otra copia desaparece.
        let mut nueva: Vec<Option<Entrada>> = salida.iter().take(puesto).copied().collect();
        nueva.push(Some(e));
        nueva.extend(salida.iter().skip(puesto).copied().filter(|x| *x != Some(e)));
        nueva.resize(n, None);
        salida = nueva;
        puesto += 1;
    }
    salida
}

/// El byte de una entrada en la tabla de índices de la unidad; `almacen` es el
/// sitio de la referencia entre las direcciones del cuadro.
pub fn byte_de_entrada((i, parte): Entrada, refs: &[Referencia], almacen: u8) -> u8 {
    let larga = refs.get(i).is_some_and(|r| r.larga & parte == parte);
    u8::from(larga) << 6 | u8::from(parte == CUADRO) << 5 | (almacen & 0xf) << 1 | u8::from(parte == ABAJO)
}

/// Aplica a las referencias las marcas de la imagen `a`, ya decodificada, que
/// está en `actual` de `refs`.
pub fn marcar(refs: &mut [Referencia], actual: usize, a: &Actual, r: &Rebanada) {
    if !r.referencia {
        return;
    }
    let partes: &[u8] = if a.campo == CUADRO { &[CUADRO] } else { &[ARRIBA, ABAJO] };
    let mut larga = r.idr_larga.then_some(0u32);
    let soltar_indice = |refs: &mut [Referencia], indice: u32, salvo: usize| {
        for (i, x) in refs.iter_mut().enumerate() {
            if i != salvo && x.indice_largo == indice {
                x.larga = 0;
            }
        }
    };
    for m in &r.marcas {
        match *m {
            Marca::CortaFuera(diferencia) | Marca::CortaALarga { diferencia, .. } => {
                let numero = a.pic_num() - (i64::from(diferencia) + 1);
                let destino = match *m {
                    Marca::CortaALarga { indice, .. } => Some(indice),
                    _ => None,
                };
                let encontrada = partes.iter().find_map(|&p| {
                    (0..refs.len())
                        .find(|&i| refs.get(i).is_some_and(|x| x.corta & p == p && a.numero(x, p) == numero))
                        .map(|i| (i, p))
                });
                let Some((i, p)) = encontrada else { continue };
                if let Some(indice) = destino {
                    soltar_indice(refs, indice, i);
                }
                if let Some(x) = refs.get_mut(i) {
                    x.corta &= !p;
                    if let Some(indice) = destino {
                        x.larga |= p;
                        x.indice_largo = indice;
                    }
                }
            }
            Marca::LargaFuera(numero) => {
                let encontrada = partes.iter().find_map(|&p| {
                    (0..refs.len())
                        .find(|&i| {
                            refs.get(i).is_some_and(|x| x.larga & p == p && a.numero_largo(x, p) == i64::from(numero))
                        })
                        .map(|i| (i, p))
                });
                if let Some((i, p)) = encontrada
                    && let Some(x) = refs.get_mut(i)
                {
                    x.larga &= !p;
                }
            }
            Marca::TopeLargo(tope) => {
                for x in refs.iter_mut().filter(|x| x.indice_largo.saturating_add(1) > tope) {
                    x.larga = 0;
                }
            }
            Marca::Todo => {
                for (i, x) in refs.iter_mut().enumerate() {
                    if i != actual {
                        (x.corta, x.larga) = (0, 0);
                    }
                }
            }
            Marca::ActualLarga(indice) => {
                soltar_indice(refs, indice, actual);
                larga = Some(indice);
            }
        }
    }
    if let Some(x) = refs.get_mut(actual) {
        match larga {
            Some(indice) => {
                x.larga |= a.campo;
                x.corta &= !a.campo;
                x.indice_largo = indice;
            }
            None => x.corta |= a.campo,
        }
    }
}
