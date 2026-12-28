//! El estado que H.264 lleva de una imagen a otra: la cuenta de orden (POC),
//! qué cuadros y campos son referencia (marcado) y las listas de cada porción
//! (8.2 de la norma). Los números del flujo pueden ser cualquiera: las cuentas
//! dan la vuelta, no fallan.

use alloc::vec::Vec;

use super::cabeceras::{Marcado, Porcion, Reorden, Sps, Tipo};

/// Qué campos de un cuadro: el de arriba, el de abajo o los dos.
pub(super) const ARRIBA: u8 = 1;
pub(super) const ABAJO: u8 = 2;
pub(super) const CUADRO: u8 = 3;

/// Un sitio del almacén de referencias: un cuadro o un par de campos.
#[derive(Clone, Copy)]
pub(super) struct Referencia {
    /// El búfer de quien pide donde quedó.
    pub bufer: u32,
    /// Su sitio entre los 16 que ve el hardware.
    pub sitio: u8,
    pub frame_num: u32,
    /// Luma de arriba y de abajo.
    pub poc: [i32; 2],
    /// Los campos que son referencia de corto y de largo plazo.
    pub cortos: u8,
    pub largos: u8,
    /// Su índice de largo plazo, si `largos` no es cero.
    pub indice: u32,
}

/// Una entrada de una lista: qué referencia y qué de ella.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Entrada {
    pub de: usize,
    pub campos: u8,
}

/// El primer campo decodificado, que espera a su pareja.
#[derive(Clone, Copy)]
struct Pareja {
    bufer: u32,
    frame_num: u32,
    campo: u8,
    poc: [i32; 2],
}

/// La cuenta de orden de lo que `campos` dice.
fn de_campos(poc: [i32; 2], campos: u8) -> i32 {
    match campos {
        ARRIBA => poc[0],
        ABAJO => poc[1],
        _ => poc[0].min(poc[1]),
    }
}

impl Referencia {
    /// `FrameNumWrap` de un cuadro corto visto desde `actual`.
    fn numero(&self, actual: u32, maximo: u32) -> i64 {
        if self.frame_num > actual { i64::from(self.frame_num) - i64::from(maximo) } else { i64::from(self.frame_num) }
    }

    fn marcas(&self, larga: bool) -> u8 {
        if larga { self.largos } else { self.cortos }
    }
}

#[derive(Default)]
pub(super) struct Dpb {
    pub referencias: Vec<Referencia>,
    /// De la última referencia: la parte alta y baja de su POC (tipo 0).
    poc_msb: i32,
    poc_lsb: i32,
    /// De la última imagen (tipos 1 y 2).
    frame_num: u32,
    desfase_frame_num: i32,
    pareja: Option<Pareja>,
}

impl Dpb {
    /// Si la imagen de `p` es el segundo campo de lo que hay en `bufer`, la
    /// cuenta de orden del primero.
    pub fn pareja_de(&self, bufer: u32, p: &Porcion) -> Option<[i32; 2]> {
        self.pareja
            .filter(|c| !p.idr && p.campo != CUADRO && c.bufer == bufer && c.frame_num == p.frame_num && c.campo == p.campo ^ CUADRO)
            .map(|c| c.poc)
    }

    /// La cuenta de orden de la imagen de `p`: (arriba, abajo). De un campo
    /// solo vale la suya.
    pub fn poc(&mut self, s: &Sps, p: &Porcion) -> [i32; 2] {
        let maximo = 1i32 << s.log2_frame_num;
        if p.idr {
            self.poc_msb = 0;
            self.poc_lsb = 0;
            self.frame_num = 0;
            self.desfase_frame_num = 0;
        }
        let desfase = if p.idr {
            0
        } else if self.frame_num > p.frame_num {
            self.desfase_frame_num.wrapping_add(maximo)
        } else {
            self.desfase_frame_num
        };
        self.frame_num = p.frame_num;
        self.desfase_frame_num = desfase;
        let v = match s.tipo_poc {
            0 => {
                let ciclo = 1i32 << s.log2_poc_lsb;
                let lsb = p.poc_lsb as i32;
                let msb = if lsb < self.poc_lsb && self.poc_lsb.wrapping_sub(lsb) >= ciclo / 2 {
                    self.poc_msb.wrapping_add(ciclo)
                } else if lsb > self.poc_lsb && lsb.wrapping_sub(self.poc_lsb) > ciclo / 2 {
                    self.poc_msb.wrapping_sub(ciclo)
                } else {
                    self.poc_msb
                };
                if p.referencia {
                    self.poc_msb = msb;
                    self.poc_lsb = lsb;
                }
                let v = msb.wrapping_add(lsb);
                [v, if p.campo == CUADRO { v.wrapping_add(p.delta_abajo) } else { v }]
            }
            1 => {
                let largo = s.ciclo_poc.len() as i64;
                let mut absoluto = if largo != 0 { i64::from(desfase) + i64::from(p.frame_num) } else { 0 };
                if !p.referencia && absoluto > 0 {
                    absoluto -= 1;
                }
                let mut esperado = 0i32;
                if absoluto > 0 && largo > 0 {
                    let vueltas = ((absoluto - 1) / largo) as i32;
                    let dentro = ((absoluto - 1) % largo) as usize;
                    let por_vuelta = s.ciclo_poc.iter().fold(0i32, |a, &b| a.wrapping_add(b));
                    esperado = vueltas.wrapping_mul(por_vuelta);
                    for &d in s.ciclo_poc.iter().take(dentro + 1) {
                        esperado = esperado.wrapping_add(d);
                    }
                }
                if !p.referencia {
                    esperado = esperado.wrapping_add(s.desfase_no_referencia);
                }
                let arriba = esperado.wrapping_add(p.delta_poc[0]);
                let abajo = if p.campo == ABAJO {
                    arriba.wrapping_add(s.desfase_abajo)
                } else {
                    arriba.wrapping_add(s.desfase_abajo).wrapping_add(p.delta_poc[1])
                };
                [arriba, abajo]
            }
            _ => {
                let doble = desfase.wrapping_add(p.frame_num as i32).wrapping_mul(2);
                let v = if p.idr {
                    0
                } else if p.referencia {
                    doble
                } else {
                    doble.wrapping_sub(1)
                };
                [v, v]
            }
        };
        match p.campo {
            ARRIBA => [v[0], 0],
            ABAJO => [0, v[1]],
            _ => v,
        }
    }

    /// Deja fuera lo que quien pide ya puede pisar. Con un segundo campo, el
    /// primero está en el destino y se queda.
    pub fn podar(&mut self, destino: u32, referencias: &[u32], segundo: bool) {
        self.referencias.retain(|r| if r.bufer == destino { segundo } else { referencias.contains(&r.bufer) });
    }

    /// Las entradas de una lista a partir de los cuadros ya ordenados: en
    /// campos se alternan las paridades empezando por la propia (8.2.4.2.5).
    fn entradas(&self, cuadros: &[usize], campo: u8, larga: bool) -> Vec<Entrada> {
        if campo == CUADRO {
            return cuadros.iter().map(|&de| Entrada { de, campos: CUADRO }).collect();
        }
        let buscar = |desde: usize, bit: u8| {
            (desde..cuadros.len()).find(|&k| self.referencias.get(cuadros[k]).is_some_and(|r| r.marcas(larga) & bit != 0))
        };
        let paridades = [campo, campo ^ CUADRO];
        let mut siguiente = [0; 2];
        let mut turno = 0;
        let mut v = Vec::new();
        // Cuando una paridad se acaba, sigue la otra hasta acabarse.
        let mut quedan = [true; 2];
        while quedan[0] || quedan[1] {
            if quedan[turno] {
                match buscar(siguiente[turno], paridades[turno]) {
                    Some(k) => {
                        v.push(Entrada { de: cuadros[k], campos: paridades[turno] });
                        siguiente[turno] = k + 1;
                    }
                    None => quedan[turno] = false,
                }
            }
            turno ^= 1;
        }
        v
    }

    /// Las listas 0 y 1 de una porción.
    pub fn listas(&self, s: &Sps, p: &Porcion, poc: [i32; 2]) -> [Vec<Option<Entrada>>; 2] {
        if p.tipo == Tipo::I {
            return [Vec::new(), Vec::new()];
        }
        let campo = p.campo;
        let maximo = 1u32 << s.log2_frame_num;
        // En cuadros solo cuentan los que tienen los dos campos marcados.
        let sirve = |marcas: u8| if campo == CUADRO { marcas == CUADRO } else { marcas != 0 };
        let cortas = || (0..self.referencias.len()).filter(|&i| sirve(self.referencias[i].cortos));
        let mut largas: Vec<usize> = (0..self.referencias.len()).filter(|&i| sirve(self.referencias[i].largos)).collect();
        largas.sort_by_key(|&i| self.referencias[i].indice);
        let largas = self.entradas(&largas, campo, true);
        let mut l0: Vec<Entrada>;
        let mut l1: Vec<Entrada> = Vec::new();
        if p.tipo == Tipo::P {
            let mut orden: Vec<usize> = cortas().collect();
            orden.sort_by_key(|&i| core::cmp::Reverse(self.referencias[i].numero(p.frame_num, maximo)));
            l0 = self.entradas(&orden, campo, false);
            l0.extend_from_slice(&largas);
        } else {
            let actual = de_campos(poc, campo);
            let orden = |i: usize| de_campos(self.referencias[i].poc, self.referencias[i].cortos);
            // El primer campo del mismo cuadro cuenta como anterior.
            let antecede = |i: usize| if campo == CUADRO { orden(i) < actual } else { orden(i) <= actual };
            let mut antes: Vec<usize> = cortas().filter(|&i| antecede(i)).collect();
            let mut despues: Vec<usize> = cortas().filter(|&i| !antecede(i)).collect();
            antes.sort_by_key(|&i| core::cmp::Reverse(orden(i)));
            despues.sort_by_key(|&i| orden(i));
            l0 = self.entradas(&[antes.as_slice(), &despues].concat(), campo, false);
            l1 = self.entradas(&[despues.as_slice(), &antes].concat(), campo, false);
            l0.extend_from_slice(&largas);
            l1.extend_from_slice(&largas);
            if l1.len() > 1 && l0 == l1 {
                l1.swap(0, 1);
            }
        }
        let mut salida = [Vec::new(), Vec::new()];
        for (n, lista) in [l0, l1].into_iter().enumerate() {
            let cuantas = p.refs[n] as usize;
            let mut v: Vec<Option<Entrada>> = lista.into_iter().map(Some).collect();
            v.resize(cuantas, None);
            self.reordenar(&mut v, &p.reorden[n], p, maximo);
            salida[n] = v;
        }
        salida
    }

    /// La referencia de corto plazo con ese `PicNum` (8.2.4.1).
    fn corta(&self, numero: i64, p: &Porcion, maximo: u32) -> Option<Entrada> {
        let (cuadro, campos) = if p.campo == CUADRO {
            (numero, CUADRO)
        } else {
            (numero.div_euclid(2), if numero.rem_euclid(2) == 1 { p.campo } else { p.campo ^ CUADRO })
        };
        let de = self.referencias.iter().position(|r| r.cortos & campos == campos && r.numero(p.frame_num, maximo) == cuadro)?;
        Some(Entrada { de, campos })
    }

    /// La referencia de largo plazo con ese `LongTermPicNum`.
    fn larga(&self, numero: u32, p: &Porcion) -> Option<Entrada> {
        let (indice, campos) = if p.campo == CUADRO {
            (numero, CUADRO)
        } else {
            (numero / 2, if numero % 2 == 1 { p.campo } else { p.campo ^ CUADRO })
        };
        let de = self.referencias.iter().position(|r| r.largos & campos == campos && r.indice == indice)?;
        Some(Entrada { de, campos })
    }

    /// `CurrPicNum` y `MaxPicNum`.
    fn numeracion(p: &Porcion, maximo: u32) -> (i64, i64) {
        let (actual, maximo) = (i64::from(p.frame_num), i64::from(maximo));
        if p.campo == CUADRO { (actual, maximo) } else { (2 * actual + 1, 2 * maximo) }
    }

    fn reordenar(&self, lista: &mut Vec<Option<Entrada>>, cambios: &[Reorden], p: &Porcion, maximo: u32) {
        let (actual, tope) = Dpb::numeracion(p, maximo);
        let mut previsto = actual;
        let cuantas = lista.len();
        let mut sitio = 0;
        for &c in cambios {
            if sitio >= cuantas {
                break;
            }
            let elegido = match c {
                Reorden::Restar(d) | Reorden::Sumar(d) => {
                    let d = i64::from(d);
                    let v = if matches!(c, Reorden::Restar(_)) { previsto - d } else { previsto + d };
                    previsto = v.rem_euclid(tope);
                    let numero = if previsto > actual { previsto - tope } else { previsto };
                    self.corta(numero, p, maximo)
                }
                Reorden::Larga(n) => self.larga(n, p),
            };
            lista.insert(sitio, elegido);
            sitio += 1;
            // Quita la otra aparición de la misma y vuelve al largo pedido.
            if let Some(e) = elegido
                && let Some(otra) = lista.iter().skip(sitio).position(|&x| x == Some(e))
            {
                lista.remove(sitio + otra);
            }
            lista.truncate(cuantas);
        }
    }

    /// Aplica el marcado de la imagen recién decodificada y, si es
    /// referencia, la guarda. `poc` es el suyo.
    pub fn marcar(&mut self, s: &Sps, p: &Porcion, bufer: u32, poc: [i32; 2]) {
        let segundo = self.pareja_de(bufer, p).is_some();
        self.pareja = (p.campo != CUADRO && !segundo).then_some(Pareja { bufer, frame_num: p.frame_num, campo: p.campo, poc });
        if !p.referencia {
            return;
        }
        let maximo = 1u32 << s.log2_frame_num;
        let actual = p.frame_num;
        let mut poc = poc;
        let mut frame_num = actual;
        // El índice de largo plazo si esta imagen queda de largo plazo.
        let mut larga = None;
        if p.idr {
            self.referencias.clear();
            larga = p.idr_larga.then_some(0);
        } else if let Some(operaciones) = &p.marcado {
            let (numero_actual, _) = Dpb::numeracion(p, maximo);
            for &m in operaciones {
                match m {
                    Marcado::QuitarCorta(d) => {
                        if let Some(e) = self.corta(numero_actual - i64::from(d), p, maximo) {
                            self.referencias[e.de].cortos &= !e.campos;
                        }
                    }
                    Marcado::QuitarLarga(n) => {
                        if let Some(e) = self.larga(n, p) {
                            self.referencias[e.de].largos &= !e.campos;
                        }
                    }
                    Marcado::HacerLarga { diferencia, indice } => {
                        if let Some(e) = self.corta(numero_actual - i64::from(diferencia), p, maximo) {
                            // El índice deja libre a quien lo tenía; su pareja lo conserva.
                            for (i, r) in self.referencias.iter_mut().enumerate() {
                                if i != e.de && r.indice == indice {
                                    r.largos = 0;
                                }
                            }
                            let r = &mut self.referencias[e.de];
                            r.cortos &= !e.campos;
                            r.largos |= e.campos;
                            r.indice = indice;
                        }
                    }
                    Marcado::MaximoLargas(n) => {
                        for r in &mut self.referencias {
                            if r.indice >= n {
                                r.largos = 0;
                            }
                        }
                    }
                    Marcado::QuitarTodo => {
                        self.referencias.clear();
                        // La imagen cuenta como la primera de una secuencia.
                        let base = de_campos(poc, p.campo);
                        poc = [poc[0].wrapping_sub(base), poc[1].wrapping_sub(base)];
                        frame_num = 0;
                        self.poc_msb = 0;
                        self.poc_lsb = if p.campo == ABAJO { 0 } else { poc[0] };
                        self.frame_num = 0;
                        self.desfase_frame_num = 0;
                    }
                    Marcado::EstaEsLarga(n) => {
                        self.referencias.retain(|r| r.bufer == bufer || r.largos == 0 || r.indice != n);
                        larga = Some(n);
                    }
                }
            }
            self.referencias.retain(|r| r.cortos | r.largos != 0);
        } else if !(segundo && self.referencias.iter().any(|r| r.bufer == bufer && r.cortos != 0)) {
            // Ventana deslizante: sale la corta más vieja.
            let tope = s.referencias_maximas.max(1) as usize;
            while self.referencias.len() >= tope {
                let vieja = self
                    .referencias
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.largos == 0 && r.bufer != bufer)
                    .min_by_key(|(_, r)| r.numero(actual, maximo))
                    .map(|(i, _)| i);
                let Some(i) = vieja else {
                    break;
                };
                self.referencias.remove(i);
            }
        }

        let (cortos, largos) = if larga.is_some() { (0, p.campo) } else { (p.campo, 0) };
        if let Some(r) = self.referencias.iter_mut().find(|r| r.bufer == bufer) {
            // El segundo campo se junta con el primero.
            r.cortos |= cortos;
            r.largos |= largos;
            r.indice = larga.unwrap_or(r.indice);
            r.poc = poc;
            return;
        }
        // Un flujo que no libera referencias no pasa de 16.
        while self.referencias.len() >= 16 {
            self.referencias.remove(0);
        }
        let sitio = (0..16).find(|&n| self.referencias.iter().all(|r| r.sitio != n)).unwrap_or(0);
        self.referencias.push(Referencia { bufer, sitio, frame_num, poc, cortos, largos, indice: larga.unwrap_or(0) });
    }
}
