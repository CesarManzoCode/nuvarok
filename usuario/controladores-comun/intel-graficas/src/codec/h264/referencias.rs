//! El estado que H.264 lleva de un cuadro a otro: la cuenta de orden (POC), qué
//! cuadros son referencia (marcado) y las listas de cada porción. Solo cuadros
//! completos (sin campos). Los números del flujo pueden ser cualquiera: las
//! cuentas dan la vuelta, no fallan.

use alloc::vec::Vec;

use super::cabeceras::{Marcado, Porcion, Reorden, Sps, Tipo};

/// Un cuadro marcado como referencia.
#[derive(Clone, Copy)]
pub(super) struct Referencia {
    /// El búfer de quien pide donde quedó.
    pub bufer: u32,
    /// Su sitio entre los 16 que ve el hardware.
    pub sitio: u8,
    pub frame_num: u32,
    /// Luma de arriba y de abajo.
    pub poc: [i32; 2],
    /// Su índice si es de largo plazo.
    pub larga: Option<u32>,
}

impl Referencia {
    fn poc_del_cuadro(&self) -> i32 {
        self.poc[0].min(self.poc[1])
    }

    /// `PicNum` de un cuadro corto visto desde `actual`.
    fn numero(&self, actual: u32, maximo: u32) -> i64 {
        if self.frame_num > actual { i64::from(self.frame_num) - i64::from(maximo) } else { i64::from(self.frame_num) }
    }
}

#[derive(Default)]
pub(super) struct Dpb {
    pub referencias: Vec<Referencia>,
    /// De la última referencia: la parte alta y baja de su POC (tipo 0).
    poc_msb: i32,
    poc_lsb: i32,
    /// Del último cuadro (tipos 1 y 2).
    frame_num: u32,
    desfase_frame_num: i32,
}

impl Dpb {
    /// La cuenta de orden del cuadro de `p`: (arriba, abajo).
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
        match s.tipo_poc {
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
                let arriba = msb.wrapping_add(lsb);
                [arriba, arriba.wrapping_add(p.delta_abajo)]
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
                [arriba, arriba.wrapping_add(s.desfase_abajo).wrapping_add(p.delta_poc[1])]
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
        }
    }

    /// Deja fuera lo que quien pide ya puede pisar.
    pub fn podar(&mut self, destino: u32, referencias: &[u32]) {
        self.referencias.retain(|r| r.bufer != destino && referencias.contains(&r.bufer));
    }

    /// Las listas 0 y 1 de una porción, como índices en `referencias`.
    pub fn listas(&self, s: &Sps, p: &Porcion, poc: [i32; 2]) -> [Vec<Option<usize>>; 2] {
        if p.tipo == Tipo::I {
            return [Vec::new(), Vec::new()];
        }
        let maximo = 1u32 << s.log2_frame_num;
        let cortas = || (0..self.referencias.len()).filter(|&i| self.referencias[i].larga.is_none());
        let mut largas: Vec<usize> = (0..self.referencias.len()).filter(|&i| self.referencias[i].larga.is_some()).collect();
        largas.sort_by_key(|&i| self.referencias[i].larga);
        let mut l0: Vec<usize>;
        let mut l1: Vec<usize> = Vec::new();
        if p.tipo == Tipo::P {
            l0 = cortas().collect();
            l0.sort_by_key(|&i| core::cmp::Reverse(self.referencias[i].numero(p.frame_num, maximo)));
            l0.extend_from_slice(&largas);
        } else {
            let actual = poc[0].min(poc[1]);
            let mut antes: Vec<usize> = cortas().filter(|&i| self.referencias[i].poc_del_cuadro() < actual).collect();
            let mut despues: Vec<usize> = cortas().filter(|&i| self.referencias[i].poc_del_cuadro() >= actual).collect();
            antes.sort_by_key(|&i| core::cmp::Reverse(self.referencias[i].poc_del_cuadro()));
            despues.sort_by_key(|&i| self.referencias[i].poc_del_cuadro());
            l0 = [antes.as_slice(), &despues, &largas].concat();
            l1 = [despues.as_slice(), &antes, &largas].concat();
            if l1.len() > 1 && l0 == l1 {
                l1.swap(0, 1);
            }
        }
        let mut salida = [Vec::new(), Vec::new()];
        for (n, lista) in [l0, l1].into_iter().enumerate() {
            let cuantas = p.refs[n] as usize;
            let mut v: Vec<Option<usize>> = lista.into_iter().map(Some).collect();
            v.resize(cuantas, None);
            self.reordenar(&mut v, &p.reorden[n], p.frame_num, maximo);
            salida[n] = v;
        }
        salida
    }

    fn reordenar(&self, lista: &mut Vec<Option<usize>>, cambios: &[Reorden], actual: u32, maximo: u32) {
        let maximo64 = i64::from(maximo);
        let mut previsto = i64::from(actual);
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
                    previsto = v.rem_euclid(maximo64);
                    let numero = if previsto > i64::from(actual) { previsto - maximo64 } else { previsto };
                    self.referencias.iter().position(|r| r.larga.is_none() && r.numero(actual, maximo) == numero)
                }
                Reorden::Larga(n) => self.referencias.iter().position(|r| r.larga == Some(n)),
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

    /// Aplica el marcado del cuadro recién decodificado y, si es referencia, lo
    /// guarda. `poc` es el suyo.
    pub fn marcar(&mut self, s: &Sps, p: &Porcion, bufer: u32, poc: [i32; 2]) {
        if !p.referencia {
            return;
        }
        let maximo = 1u32 << s.log2_frame_num;
        let actual = p.frame_num;
        let mut nueva = Referencia { bufer, sitio: 0, frame_num: actual, poc, larga: None };
        if p.idr {
            self.referencias.clear();
            nueva.larga = p.idr_larga.then_some(0);
        } else if let Some(operaciones) = &p.marcado {
            for &m in operaciones {
                match m {
                    Marcado::QuitarCorta(d) => {
                        let numero = i64::from(actual) - i64::from(d);
                        self.referencias.retain(|r| r.larga.is_some() || r.numero(actual, maximo) != numero);
                    }
                    Marcado::QuitarLarga(n) => self.referencias.retain(|r| r.larga != Some(n)),
                    Marcado::HacerLarga { diferencia, indice } => {
                        let numero = i64::from(actual) - i64::from(diferencia);
                        self.referencias.retain(|r| r.larga != Some(indice));
                        if let Some(r) = self.referencias.iter_mut().find(|r| r.larga.is_none() && r.numero(actual, maximo) == numero) {
                            r.larga = Some(indice);
                        }
                    }
                    Marcado::MaximoLargas(n) => {
                        self.referencias.retain(|r| r.larga.is_none_or(|l| l < n));
                    }
                    Marcado::QuitarTodo => {
                        self.referencias.clear();
                        // El cuadro cuenta como el primero de una secuencia.
                        let base = nueva.poc_del_cuadro();
                        nueva.poc = [nueva.poc[0].wrapping_sub(base), nueva.poc[1].wrapping_sub(base)];
                        nueva.frame_num = 0;
                        self.poc_msb = 0;
                        self.poc_lsb = nueva.poc[0];
                        self.frame_num = 0;
                        self.desfase_frame_num = 0;
                    }
                    Marcado::EstaEsLarga(n) => {
                        self.referencias.retain(|r| r.larga != Some(n));
                        nueva.larga = Some(n);
                    }
                }
            }
        } else {
            // Ventana deslizante: sale la corta más vieja.
            let tope = s.referencias_maximas.max(1) as usize;
            while self.referencias.len() >= tope {
                let vieja = self
                    .referencias
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.larga.is_none())
                    .min_by_key(|(_, r)| r.numero(actual, maximo))
                    .map(|(i, _)| i);
                let Some(i) = vieja else {
                    break;
                };
                self.referencias.remove(i);
            }
        }
        // Un flujo que no libera referencias no pasa de 16.
        while self.referencias.len() >= 16 {
            self.referencias.remove(0);
        }
        nueva.sitio = (0..16).find(|&n| self.referencias.iter().all(|r| r.sitio != n)).unwrap_or(0);
        self.referencias.push(nueva);
    }
}
