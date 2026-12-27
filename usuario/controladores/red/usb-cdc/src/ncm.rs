//! CDC-NCM 1.0: varias tramas por transferencia, en bloques NTB.

use red_usb::preludio::*;

use crate::ecm::Comunes;

const PARAMETROS_NTB: u8 = 0x80;
const FIJAR_FORMATO: u8 = 0x84;
const FIJAR_TAMANO_ENTRADA: u8 = 0x86;
/// Descriptor funcional NCM.
const NCM: u8 = 0x1a;

const NTH16: u32 = 0x484d_434e;
const NDP16: u32 = 0x304d_434e;
const NDP16_CRC: u32 = 0x314d_434e;
const LARGO_NTH16: usize = 12;
/// Lo más que se usa de un bloque, en cada sentido.
const TOPE_NTB: u32 = 16 * 1024;

pub struct Ncm {
    c: Comunes,
    puntos: Puntos,
    entrada: u32,
    salida: usize,
    divisor: usize,
    resto: usize,
    alineacion: usize,
    maximo: usize,
    /// (desplazamiento, largo) de las tramas del bloque que se arma.
    puestas: Vec<(u16, u16)>,
    secuencia: u16,
}

impl Ncm {
    pub fn iniciar(usb: &mut Usb, diario: &mut Diario) -> Result<Ncm, Fallo> {
        let mut c = Comunes::leer(usb, diario)?;
        let capacidades = crate::control(usb)?
            .descriptores()
            .find(|d| d.len() >= 6 && d[1] == 0x24 && d[2] == NCM)
            .map_or(0, |d| d[5]);
        c.filtra = capacidades & 1 != 0;
        let mut n = Ncm {
            c,
            puntos: Puntos { entrada: 0, salida: 0, paquete: 512, interrupcion: None },
            entrada: TOPE_NTB,
            salida: 2048,
            divisor: 4,
            resto: 0,
            alineacion: 4,
            maximo: 0,
            puestas: Vec::new(),
            secuencia: 0,
        };
        n.programar(usb, diario)?;
        Ok(n)
    }

    /// Los parámetros se fijan con la interfaz de datos apagada (NCM 1.0, 7.2).
    fn programar(&mut self, usb: &mut Usb, diario: &mut Diario) -> Result<(), Fallo> {
        self.c.apagar(usb)?;
        let mut p = [0u8; 28];
        let n = usb.leer_clase(PARAMETROS_NTB, 0, self.c.control, &mut p)?;
        if n < p.len() {
            return Err(Fallo::protocolo(format!("GET_NTB_PARAMETERS devolvió {} bytes de 28", n)));
        }
        let campo16 = |d| usize::from(le16(&p, d).unwrap_or(0));
        let formatos = campo16(2);
        self.entrada = le32(&p, 4).unwrap_or(2048).clamp(2048, TOPE_NTB);
        self.salida = le32(&p, 16).unwrap_or(2048).clamp(2048, TOPE_NTB) as usize;
        self.divisor = campo16(20).clamp(1, 512);
        self.resto = campo16(22);
        self.alineacion = campo16(24).clamp(4, 512);
        self.maximo = campo16(26);
        if formatos & 2 != 0 {
            usb.escribir_clase(FIJAR_FORMATO, 0, self.c.control, &[])?;
        }
        if let Err(f) = usb.escribir_clase(FIJAR_TAMANO_ENTRADA, 0, self.c.control, &self.entrada.to_le_bytes()) {
            diario.avisar(format!("el aparato no aceptó bloques de {} bytes: {}", self.entrada, f));
            self.entrada = le32(&p, 4).unwrap_or(2048).clamp(2048, 65536);
        }
        self.puntos = self.c.activar(usb)?;
        if let Err(f) = self.c.aplicar_filtro(usb) {
            diario.avisar(format!("el aparato no tomó el filtro: {}", f));
        }
        diario.anotar(format!("bloques NTB de {} al entrar y {} al salir", self.entrada, self.salida));
        Ok(())
    }

    /// Dónde empieza la trama siguiente: el dato tras su cabecera Ethernet
    /// cumple `wNdpOutDivisor` y `wNdpOutPayloadRemainder`.
    fn lugar(&self, desde: usize) -> usize {
        let quiero = (self.resto + self.divisor * 14 - 14) % self.divisor;
        desde + (quiero + self.divisor - desde % self.divisor) % self.divisor
    }

    fn leer_ndp(&self, b: &[u8], mut ndp: usize, recibo: &mut Recibo) {
        // Tope de tablas encadenadas, por si el aparato las cierra en anillo.
        for _ in 0..32 {
            if ndp == 0 {
                return;
            }
            let (Some(firma), Some(largo)) = (le32(b, ndp), le16(b, ndp + 4)) else {
                recibo.errores += 1;
                return;
            };
            if firma != NDP16 && firma != NDP16_CRC {
                recibo.errores += 1;
                return;
            }
            let fin = ndp.saturating_add(usize::from(largo)).min(b.len());
            let mut d = ndp + 8;
            while d + 4 <= fin {
                let (i, mut l) = (usize::from(le16(b, d).unwrap_or(0)), usize::from(le16(b, d + 2).unwrap_or(0)));
                if i == 0 || l == 0 {
                    break;
                }
                if firma == NDP16_CRC {
                    l = l.saturating_sub(4);
                }
                match b.get(i..i.saturating_add(l)) {
                    Some(t) => recibo.simple(t),
                    None => recibo.errores += 1,
                }
                d += 4;
            }
            ndp = usize::from(le16(b, ndp + 6).unwrap_or(0));
        }
    }
}

impl Chip for Ncm {
    fn nombre(&self) -> String {
        String::from("CDC-NCM")
    }

    fn mac(&self) -> [u8; 6] {
        self.c.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        self.c.capacidades()
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: self.entrada as usize, rx_en_vuelo: 8, tx: self.salida }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if bufer.is_empty() {
            self.puestas.clear();
            bufer.resize(LARGO_NTH16, 0);
        }
        let inicio = self.lugar(bufer.len());
        let fin = inicio + envio.datos.len();
        // La tabla: cabecera de 8, una entrada por trama y la de cierre.
        let tabla = 8 + 4 * (self.puestas.len() + 2);
        if fin.next_multiple_of(self.alineacion) + tabla > self.salida || (self.maximo != 0 && self.puestas.len() >= self.maximo) {
            if self.puestas.is_empty() {
                bufer.clear();
                return Err(ErrorTx::Medida);
            }
            return Ok(false);
        }
        bufer.resize(inicio, 0);
        bufer.extend_from_slice(envio.datos);
        self.puestas.push((inicio as u16, envio.datos.len() as u16));
        Ok(true)
    }

    fn cerrar(&mut self, bufer: &mut Vec<u8>) -> bool {
        alinear(bufer, self.alineacion);
        let ndp = bufer.len();
        bufer.extend_from_slice(&NDP16.to_le_bytes());
        bufer.extend_from_slice(&((8 + 4 * (self.puestas.len() + 1)) as u16).to_le_bytes());
        bufer.extend_from_slice(&[0, 0]);
        for (i, l) in self.puestas.drain(..).chain([(0, 0)]) {
            bufer.extend_from_slice(&i.to_le_bytes());
            bufer.extend_from_slice(&l.to_le_bytes());
        }
        let total = bufer.len() as u16;
        if let Some(c) = bufer.get_mut(..LARGO_NTH16) {
            c[..4].copy_from_slice(&NTH16.to_le_bytes());
            c[4..6].copy_from_slice(&(LARGO_NTH16 as u16).to_le_bytes());
            c[6..8].copy_from_slice(&self.secuencia.to_le_bytes());
            c[8..10].copy_from_slice(&total.to_le_bytes());
            c[10..12].copy_from_slice(&(ndp as u16).to_le_bytes());
        }
        self.secuencia = self.secuencia.wrapping_add(1);
        // Un bloque del tamaño máximo no lleva paquete vacío (NCM 1.0, 3.2.2).
        bufer.len() < self.salida
    }

    fn desarmar(&mut self, b: &[u8], recibo: &mut Recibo) {
        match (le32(b, 0), le16(b, 10)) {
            (Some(NTH16), Some(ndp)) => self.leer_ndp(b, usize::from(ndp), recibo),
            _ => recibo.errores += 1,
        }
    }

    fn interrupcion(&mut self, _usb: &Usb, datos: &[u8]) -> bool {
        self.c.aviso(datos)
    }

    fn leer_enlace(&mut self, _usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        Ok(self.c.enlace)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        self.c.filtrar(usb, f)
    }

    fn fijar_mtu(&mut self, _usb: &Usb, _mtu: u16) -> Result<(), Fallo> {
        Ok(())
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        let mut diario = Diario::nuevo("ctl-red-usb-cdc");
        self.puestas.clear();
        self.programar(usb, &mut diario)
    }
}
