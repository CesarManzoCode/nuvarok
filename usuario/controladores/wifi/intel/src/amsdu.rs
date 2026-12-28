//! Cuánto se puede juntar en un A-MSDU al enviar: lo que recibe la estación, lo que
//! el firmware ve que conviene a la tasa que lleva y lo que cabe en la memoria del
//! chip. Juntarlas es cosa del servicio, que lo sabe con `Evento::JuntaHasta`.

use controlador::Fallo;
use controlador::familias::wifi::{Banda, Evento};
use intel_wifi::{Arma, Familia, en32};

use crate::chip::Chip;
use crate::estaciones::bit;

/// Lo que el FIFO necesita además de la trama.
const RESERVA: u32 = 256;
/// Lo que lleva una trama de datos además de su contenido.
const CABECERAS: u32 = 64;
/// Con menos no caben dos tramas normales: no vale la pena.
const MINIMO: u32 = 2000;

/// Los tamaños de los FIFO de envío, por procesador de radio.
pub type Fifos = [[u32; 15]; 2];

impl Chip {
    /// Si no se sabe lo que cabe, no se juntan tramas.
    pub fn medir_fifos(&mut self) {
        if let Err(f) = self.leer_fifos() {
            self.diario.avisar(alloc::format!("leer la memoria del chip: {}", f));
        }
    }

    /// `SHARED_MEM_CFG`.
    fn leer_fifos(&mut self) -> Result<(), Fallo> {
        self.fifos = Default::default();
        let vacia = Arma::nueva();
        let r = if self.u.capa(80) { self.orden(2, 0x00, &vacia)? } else { self.orden(0, 0x25, &vacia)? };
        let (partes, desde, cuantos) = if self.nuevo() { ((en32(&r, 32) as usize).min(2), 40, 15) } else { (1, 20, 8) };
        if r.len() < desde + 72 * (partes.max(1) - 1) + 4 * cuantos {
            return Err(Fallo::protocolo(alloc::format!("la memoria del chip se describió con {} bytes", r.len())));
        }
        for (p, f) in self.fifos.iter_mut().enumerate().take(partes) {
            for (n, v) in f.iter_mut().enumerate().take(cuantos) {
                *v = en32(&r, desde + 72 * p + 4 * n);
            }
        }
        Ok(())
    }

    /// Lo que cabe en el FIFO por el que salen los datos de un TID.
    fn cabe_en_fifo(&self, k: usize, tid: usize) -> u32 {
        let s = &self.estaciones[k];
        let he = s.e.enlaces.iter().any(|l| l.he.is_some());
        let ac = crate::envio::acceso_de(tid) as usize;
        // Lo de HE sale también por los FIFO que dispara el punto, que van aparte. En
        // 22000 el primero es el de órdenes; desde BZ no.
        let n = match (self.nuevo(), self.m.mac.familia >= Familia::Bz) {
            (false, _) => ac,
            (true, true) => ac + if he { 4 } else { 0 },
            (true, false) => 1 + ac + if he { 4 } else { 0 },
        };
        let doble = self.u.capa(40);
        let cada = s.fw.iter().map(|(enlace, _)| {
            let banda = self.donde(s.e.interfaz, *enlace).ok().and_then(|(i, e)| self.canal_de(i, e)).map_or(Banda::G2, |c| c.banda);
            self.fifos[usize::from(doble && banda != Banda::G2)][n]
        });
        cada.min().unwrap_or(0).saturating_sub(RESERVA)
    }

    /// Le dice al servicio hasta cuánto juntar hacia una estación y en qué TID.
    fn decir_junta(&mut self, k: usize, tids: u8, largo: u32) {
        let mut tids = tids;
        let mut largo = largo;
        for t in 0..8 {
            if tids & 1 << t != 0 {
                let cabe = self.cabe_en_fifo(k, t);
                if cabe < MINIMO {
                    tids &= !(1 << t);
                } else {
                    largo = largo.min(cabe);
                }
            }
        }
        largo = largo.saturating_sub(CABECERAS);
        if largo < MINIMO {
            (tids, largo) = (0, 0);
        }
        let nueva = (tids, largo.min(u32::from(u16::MAX)) as u16);
        let s = &mut self.estaciones[k];
        if s.junta != nueva {
            s.junta = nueva;
            let estacion = s.e.id;
            self.evento(Evento::JuntaHasta { estacion, tids: nueva.0, largo: nueva.1 });
        }
    }

    /// Lo que dijo el firmware de una estación en un enlace. Con varios enlaces rige
    /// lo que valga en todos.
    pub fn junta_del_firmware(&mut self, k: usize, sta: u8, largo: u32, tids: u32) {
        let s = &mut self.estaciones[k];
        s.juntas.retain(|j| j.0 != sta);
        s.juntas.push((sta, tids as u8, largo));
        let de_todas = s.fw.iter().map(|(_, sta)| s.juntas.iter().find(|j| j.0 == *sta).map_or((0, 0), |j| (j.1, j.2)));
        let (tids, largo) = de_todas.fold((0xff, u32::MAX), |a, j| (a.0 & j.0, a.1.min(j.1)));
        self.decir_junta(k, tids, largo);
    }

    /// En 7000 a 9000 se junta dentro de los `BlockAck` que lo acordaron. Los de
    /// antes de 9000 pierden el paso de su FIFO con los A-MSDU: ahí no se juntan.
    pub fn junta_vieja(&mut self, k: usize, tid: u8, si: bool) {
        let si = si && self.m.mac.familia >= Familia::S9000;
        let s = &mut self.estaciones[k];
        let uno = bit(tid & 7) as u8;
        s.acordados = if si { s.acordados | uno } else { s.acordados & !uno };
        let (tids, primero) = (s.acordados, s.e.enlaces.first().cloned());
        let banda = self.estaciones[k].fw.first().and_then(|(l, _)| self.donde(self.estaciones[k].e.interfaz, *l).ok()).and_then(|(i, e)| self.canal_de(i, e)).map_or(Banda::G2, |c| c.banda);
        let largo = primero.map_or(0, |l| u32::from(crate::tlc::largo_amsdu(&l, banda)));
        self.decir_junta(k, tids, largo);
    }
}
