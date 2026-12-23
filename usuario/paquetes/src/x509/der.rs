//! Lo que hace falta de DER: etiquetas de un byte y largos definidos.

#[derive(Clone, Copy)]
pub(crate) struct Der<'a>(pub &'a [u8]);

pub(crate) const BOOLEANO: u8 = 0x01;
pub(crate) const ENTERO: u8 = 0x02;
pub(crate) const BITS: u8 = 0x03;
pub(crate) const OCTETOS: u8 = 0x04;
pub(crate) const OID: u8 = 0x06;
pub(crate) const SECUENCIA: u8 = 0x30;

pub(crate) struct Valor<'a> {
    pub etiqueta: u8,
    pub contenido: &'a [u8],
    /// Con su cabecera.
    pub entero: &'a [u8],
}

impl<'a> Der<'a> {
    pub fn vacio(&self) -> bool {
        self.0.is_empty()
    }

    pub fn siguiente(&mut self) -> Option<Valor<'a>> {
        let d = self.0;
        let (&etiqueta, resto) = d.split_first()?;
        if etiqueta & 0x1f == 0x1f {
            return None;
        }
        let (&a, mut resto) = resto.split_first()?;
        let largo = if a < 0x80 {
            usize::from(a)
        } else {
            let n = usize::from(a & 0x7f);
            if n == 0 || n > 3 {
                return None;
            }
            let (l, r) = resto.split_at_checked(n)?;
            resto = r;
            l.iter().fold(0, |a, &b| (a << 8) | usize::from(b))
        };
        let (contenido, despues) = resto.split_at_checked(largo)?;
        let entero = &d[..d.len() - despues.len()];
        self.0 = despues;
        Some(Valor { etiqueta, contenido, entero })
    }

    /// El contenido del siguiente, si tiene esa etiqueta.
    pub fn esperar(&mut self, etiqueta: u8) -> Option<&'a [u8]> {
        let v = self.siguiente()?;
        (v.etiqueta == etiqueta).then_some(v.contenido)
    }

    pub fn secuencia(&mut self) -> Option<Der<'a>> {
        self.esperar(SECUENCIA).map(Der)
    }

    /// Si el siguiente tiene esa etiqueta, lo toma.
    pub fn opcional(&mut self, etiqueta: u8) -> Option<Option<&'a [u8]>> {
        if self.0.first() == Some(&etiqueta) {
            self.esperar(etiqueta).map(Some)
        } else {
            Some(None)
        }
    }

    /// Un entero sin signo, sin el cero que lo marca positivo.
    pub fn natural(&mut self) -> Option<&'a [u8]> {
        let mut v = self.esperar(ENTERO)?;
        if v.first().is_none_or(|b| b & 0x80 != 0) {
            return None;
        }
        while let [0, resto @ ..] = v {
            v = resto;
        }
        Some(v)
    }

    /// Una cadena de bits de bytes enteros.
    pub fn bits(&mut self) -> Option<&'a [u8]> {
        match self.esperar(BITS)? {
            [0, resto @ ..] => Some(resto),
            _ => None,
        }
    }
}
