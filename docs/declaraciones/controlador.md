---
id: controlador
tipo: declaracion
capa: pieza
codigo: usuario/controlador
depende_de: [comun, biblioteca, cargador-dinamico, catalogo, aparatos]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-061]
errores: [E-045, E-056, E-314, E-432, E-437, E-448, E-479]
zonas_protegidas:
  - ruta: usuario/controlador/src/cargador.rs#cargar
    huella: ""
    motivo: "Mapea código ajeno en el proceso: la comparación de la huella antes de usar nada del módulo, el W^X por segmento y la comprobación de cada reubicación. Sin la huella, un módulo de otra construcción lee los tipos con otra forma y corrompe el proceso sin avisar."
  - ruta: usuario/controlador/build.rs#huella
    huella: ""
    motivo: "Todo código cuya forma cruza entre servicio y módulo tiene que entrar en la suma. Dejar fuera una pieza hace que se acepten módulos incompatibles."
  - ruta: usuario/controlador/src/gestor.rs#grupo_seguro
    huella: ""
    motivo: "Decide si un servicio se atreve a tomar una función PCI: la rechaza si alguna de su grupo de aislamiento es de almacenamiento, pantalla o USB que no maneja este mismo proceso. El núcleo ve un solo dueño, así que esta regla solo la cumple el servicio; aflojarla deja que un DMA suyo alcance los discos."
  - ruta: usuario/controladores/red/rtl8168/src/rtl8168.rs#anillos
    huella: ""
    motivo: "El orden de las escrituras en los descriptores (dirección y largo antes que el bit de dueño `OWN`, barreras antes de avisar al chip) y la dirección de bus de cada búfer, que sale de `DominioFijar`. Un orden distinto hace que el chip lea un descriptor a medias o escriba por DMA donde la IOMMU no lo permite."
---

# controlador

La interfaz de los controladores de aparatos (`usuario/controlador`), la forma de
sus paquetes (`usuario/paquete-controladores`) y los módulos
(`usuario/controladores/<familia>/<nombre>`). Investigación:
[I-057](../investigacion/externa/I-057.md); USB, [I-065](../investigacion/externa/I-065.md).

Un **módulo** es un controlador en un objeto compartido propio. El
[catálogo](catalogo.md) lo elige por los identificadores del aparato; el servicio
de su **familia** (`red`, `sonido`…) lo mapea en su proceso, lo arranca y lo usa
por el trait de la familia. Corre dentro del servicio, no en un proceso propio: un
grupo de aislamiento de la IOMMU sigue con un solo dueño
([E-045](../errores/E-045.md)) y no hay un mensaje por cada trama.

## Qué hace y qué promete
- `Concesion::indexado` da un par índice/dato compartido entre módulos, con cerrojo del servicio.
- `Termometro` entrega además la temperatura de cada CPU y la energía de RAPL.
- `ControladorVideo::sonido_grafica` (`None` de fábrica) da el `SonidoGrafica` de una gráfica que tiene que
  alimentar el audio de su cable: `SalidaConSonido` y `CorrienteAudio`. En `TarjetaSonido`, su otro lado:
  `falta_codec_grafica`, `enumerar_de_nuevo` y `fijar_reloj_grafica`.
- `ControladorEntrada::zonas_de_color` y `fijar_color`: las luces de un aparato de entrada las pone
  el módulo que tiene su interfaz; quien no tiene, no contesta zonas.

### Partes
| Parte | Para qué |
|---|---|
| `modulo` | `modulo!`, `Contexto`, `AparatoModulo`, `Diario`, `Familia` |
| `familias` | un archivo por familia, con su trait; `Comun`, lo que hace todo controlador |
| `avisos` | `Avisos`: 256 avisos numerados por aparato en el puerto del servicio |
| `firmware` | `Firmware::leer` (espera al paquete), `leer_ya` (no espera), `primero` |
| `pci` | `Registros`, `Dma`, `Coherente`, `Tramos`, `Anillo`, `Vectores`, `Capacidades` |
| `buses` | los traits de lo que no es PCI: USB, I²C, SPI, GPIO, SDIO, serie, ACPI, HDA, virtio, VMBus |
| `remoto::usb` | una función USB por un canal: el cliente y lo que comparte con el servicio `usb` |
| `espera` | esperar al hardware, siempre con plazo |
| `fallo` | `Fallo`: causa y texto completo; `.con("qué se hacía")` |
| `reglas`, `ficha`, `indice` | con qué aparatos trabaja un módulo y cómo va en los paquetes |
| `cargador` | `Modulo`, `Modulos`, `Cargado`, `arrancar_aparte`: para el servicio |
| `catalogo` | el cliente del catálogo: para el servicio |
| `gestor` | `Gestor<F>`: el ciclo de los aparatos de una familia, para todo servicio |
| `remoto` | los traits de `buses` por un canal: el cliente y quien los atiende |
| `remoto::audio_grafica` | entre [video](video.md) y [sonido](sonido.md): la corriente y el reloj del audio por el cable, las salidas con su ELD, y soltar o devolver el sonido de una gráfica que se apaga |

### Cómo se elige
Cada regla nombra un bus y los campos que compara. Gana la que compara cosas más
específicas; a igualdad, la de mayor `preferencia`; después, el nombre. `dato` es
un número de la regla que el módulo recibe en `Contexto::dato`.

### Cómo se carga
- La **huella** (compilador, sus opciones y el código de `comun`, `biblioteca`,
  `paquete-controladores` y `controlador`) tiene que ser la del servicio: la forma de
  los tipos de Rust puede cambiar entre compilaciones. Con otra, se rechaza.
- Una memoria por segmento, nunca escribible y ejecutable a la vez; se aplican las
  reubicaciones y se cierra lo que ya no se escribe.
- Los estáticos de [biblioteca](biblioteca.md) (asignador, central de energía,
  consola…) son los del servicio, no una copia: el módulo recibe su dirección al
  arrancar.
- Varios aparatos con el mismo módulo comparten su código. Al soltar el último se
  desmapea, salvo que haya creado hilos o dejado destructores: entonces se queda.
- `arrancar_aparte` lo hace en otro hilo: el módulo o su firmware pueden estar en
  un disco que todavía no arranca.

### El gestor (`gestor.rs`)
Lo usa todo servicio que carga módulos (`red`, [buses](buses.md)). Mira la lista del
administrador, pregunta al catálogo, toma el aparato de cualquier bus, arranca su módulo
en otro hilo y devuelve `Cambio`s que el servicio aplica: `Nuevo` (se `adopta` o se
`descarta`), `Arrancado`, `Soltar` (después, `soltado`), `Quitado` y `Nota` (`escrita`: el
gestor ya la puso en la consola, y el servicio no la repite; [E-432](../errores/E-432.md)).
- `Causa::NoEsSuyo`: el módulo le preguntó al aparato y no es de los que maneja. No es una
  avería: va al diario y no a la consola, y se reintenta como los demás.
- Claves: `ANCHO` desde `Ajustes::base`; `clave()` dice de quién es cada paquete.
- `Politica`: reintento con espera creciente (de 0.5 a 60 s, 16 veces) o fija.
- Suspensión: `dormir`, suspender los controladores, `dormidos`; al volver, `despertar`.
- `con_avisos`: los controladores reciben los avisos de otra fuente, para un servicio que atiende cada uno en
  su hilo; va antes de `descubrir`.
- `ceder`: el servicio ya soltó un aparato y no lo vuelve a tomar hasta `recuperar`.
- `grupo_seguro`: no toma una función PCI cuyo grupo tenga almacenamiento, pantalla o USB
  de otro dueño.
- `Ajustes::entregar`: lo que el servicio agrega antes de dárselo al módulo.
- Uno del ACPI que cuelga de un bus no se toma directo (`cuelga`), sino como lo publique
  quien maneja el bus.

### Lo que da la plataforma a sus módulos
`buses::concesion` da el controlador embebido (`Embebido`: leer, escribir, cambiar) y la
tabla SMBIOS (`smbios::leer` la interpreta: firmware, equipo, placa y gabinete) a los aparatos a los que el servicio los
concede. `remoto::hid` es el protocolo de un aparato HID publicado por otro controlador.

### Aparatos por un canal (`remoto/`)
- Cada archivo tiene su `Cliente` (implementa el trait de `buses`) y su `Atendido`
  (lo sirve con cualquier implementación local): I²C, SPI, GPIO, SDIO, serie, virtio, VMBus.
- `mod.rs`, común a todos: `Escritor`, `Lector`, `Enlace`, la `Zona` de memoria compartida
  para lo que no cabe en el mensaje, y los avisos, que van directo al puerto del cliente.
- ACPI va sin intermediario: `acpi::Local` usa la manija del núcleo. `FuenteGpio` dice de
  dónde salen sus líneas.
- `Compuerta`: el bus duerme después de que sus clientes digan que están quietos
  (`avisar_quieto`); mientras duerme, sus operaciones esperan.
- `Cargado::conservar_modulo`: para los módulos cuyos objetos viven en otros hilos.

### Cómo se escribe un módulo
1. **Carpeta** `usuario/controladores/<familia>/<nombre>/`. No hay que anotarla en
   ningún otro lugar: la construcción arma todas las que hay. Una carpeta ahí sin
   `Cargo.toml` rompe la construcción.
2. **`Cargo.toml`**, igual en todos salvo el nombre, que es siempre
   `ctl-<familia>-<nombre>` (48 bytes como mucho). No lleva `build.rs` propio: usa el
   compartido.

```toml
[package]
name = "ctl-red-ejemplo"
version.workspace = true
edition.workspace = true
license.workspace = true
build = "../../enlace.rs"

[[bin]]
name = "ctl-red-ejemplo"
path = "src/main.rs"
test = false
bench = false

[dependencies]
biblioteca = { path = "../../../biblioteca" }
controlador = { path = "../../../controlador" }
```

3. **`src/main.rs`**. Sin función `main`: la entrada la pone `modulo!`. Este está
   completo; los identificadores y los registros son inventados.

```rust
//! Módulo del Ethernet de ejemplo.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use controlador::familias::Comun;
use controlador::familias::red::{ControladorRed, Envio, ErrorTx, EstadoEnlace, Novedades, Reanudacion, Red};
use controlador::modulo::Diario;
use controlador::pci::{Registros, Vectores};
use controlador::{Con, Contexto, Fallo, Regla, espera};

controlador::modulo! {
    nombre: "ctl-red-ejemplo",
    familia: Red,
    reglas: &[Regla::pci(0x1234, 0x0001), Regla::pci(0x1234, 0x0002).dato(1)],
    // Relativos a la carpeta de firmware, sin .zst ni .xz; admiten * y ?.
    firmware: &["ejemplo/chip-a.fw"],
    iniciar: iniciar,
}

const AVISO_IRQ: u32 = 0;
const CONTROL: usize = 0x00;
const REINICIAR: u32 = 1 << 0;
const ESTADO: usize = 0x04;

/// Los campos se sueltan en este orden, después de `drop`.
struct Ejemplo {
    regs: Registros,
    vectores: Vectores,
    aparato: Aparato,
    diario: Diario,
    mac: [u8; 6],
    enlace: EstadoEnlace,
    ausente: bool,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let regs = Registros::bar(&aparato, 0, 0x100)?;
    regs.escribir32(CONTROL, REINICIAR);
    espera::exigir("que el chip se reinicie", 100_000, || regs.leer32(CONTROL) & REINICIAR == 0)?;
    let fw = firmware.leer("ejemplo/chip-a.fw")?;
    diario.anotar(format!("reiniciado; firmware de {} bytes", fw.len()));
    let vectores = Vectores::pedir(&aparato, &avisos, AVISO_IRQ, 1, 1)?;
    // Aquí: cargar el firmware, reservar los anillos con `pci::Dma` y programarlos.
    aparato.bus_maestro(true).con("encender el bus maestro")?;
    let mac = [0x02, 0, 0, 0, 0, 1];
    Ok(Box::new(Ejemplo { regs, vectores, aparato, diario, mac, enlace: EstadoEnlace::default(), ausente: false }))
}

impl Drop for Ejemplo {
    fn drop(&mut self) {
        if !self.ausente {
            self.regs.escribir32(CONTROL, REINICIAR);
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Comun for Ejemplo {
    fn describir(&self) -> String {
        format!("estado {:#x}, interrupción {}\n", self.regs.leer32(ESTADO), self.vectores.nombre())
    }
    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }
    fn ausente(&self) -> bool {
        self.ausente
    }
    fn suspender(&mut self) -> Vec<String> {
        let _ = self.aparato.bus_maestro(false);
        alloc::vec![String::from("bus maestro apagado")]
    }
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El servicio suelta el controlador y lo vuelve a tomar.
        Err(Fallo::no_soportado("reanudar sin volver a tomar el chip"))
    }
}

impl ControladorRed for Ejemplo {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }
    fn chip(&self) -> String {
        String::from("Ejemplo A")
    }
    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }
    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        // Un aparato que salió del bus se lee como todo unos.
        self.ausente = self.regs.leer32(ESTADO) == u32::MAX;
        None
    }
    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        let _ = self.vectores.confirmar(0);
        Novedades::default()
    }
    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if !envio.es_simple() {
            return Err(ErrorTx::NoSoportado);
        }
        Err(ErrorTx::ColaLlena)
    }
}
```

4. **Reglas de todo módulo**
   - Al soltarlo (`Drop`) el aparato queda quieto antes de que se suelte su memoria.
   - Nada de `&'static` hacia el servicio: al quitar el módulo, su memoria se va.
   - Toda espera con plazo; lo que da el aparato se comprueba antes de usarlo como
     índice o largo; `wrapping_*`, `saturating_*` o `checked_*` en sus cuentas
     ([E-056](../errores/E-056.md)). Un pánico termina el servicio entero.
   - Un módulo cubre una familia de chips, no un modelo: las variantes van por `dato`
     o por lo que el chip diga de sí.
   - En la familia `almacenamiento`, y en los anfitriones USB, el firmware se pide con
     `leer_ya`: esperar al paquete sería esperar algo que depende de ellos.
   - Lo que no sabe hacer contesta `no_soportado` y se anota en «Lo que falta».
   - Lo que comparten varios módulos va en una biblioteca de
     `usuario/controladores-comun/<nombre>`, que se agrega a `members` del `Cargo.toml`
     raíz: [scsi](scsi.md), [ata](ata.md), [nvme](nvme.md).
5. **Una familia nueva**, o su trait si todavía no lo tiene, se escribe en su archivo
   de `usuario/controlador/src/familias/`. Cambiarla cambia la huella: se reconstruye
   todo.

### La familia `usb`: los anfitriones
`familias/usb.rs`, trait `AnfitrionUsb`, el mismo para xHCI, EHCI, OHCI y UHCI. Lo usa
el servicio [usb](usb.md) desde un solo hilo.
- El anfitrión pone sus puertos raíz, los aparatos que el servicio le agrega y las
  transferencias; todo lo demás (enumerar, concentradores, configuraciones) es del servicio.
- Lo que pasa sale por `tomar`, como sucesos: `Puerto`, `Terminada`, `Muerto`… `encolar`
  no espera. Cada transferencia termina una vez, o sale en lo que devuelve `cancelar`.
- Un error detiene el punto hasta `cancelar`; los isócronos no se detienen.
- `Capacidades::asigna_direccion` dice si la dirección la pone el chip (xHCI) o el servicio.
- `Tt` lleva el concentrador que traduce; `Conexion::Cedida`, que el puerto pasó al
  compañero.
- Lo opcional (corrientes, suspender, ahorro del enlace, modos de prueba, detener sin
  vaciar) contesta `no_soportado` si el módulo no lo escribe.
- `tiempo_bus` da lo que ocupa cada transacción, para quienes reparten el tiempo.

El xHCI va dentro del servicio: de él puede colgar la memoria de arranque.

### Una función USB desde otro proceso (`remoto/usb.rs`)
`Cliente::nuevo(canal)` da un `buses::usb::AparatoUsb` completo sobre el canal que entrega el
administrador. El módulo no nota la diferencia.
- Las transferencias van por el **tablero**, dos anillos de 256 lugares en memoria
  compartida, y los datos por **zonas**, memoria que el servicio tiene fijada para el
  controlador. `leer`, `escribir` y las de control también van por ahí.
- El timbre es un mensaje sin respuesta, y solo si el servicio se había dormido. Cada fin
  llega como un aviso al puerto del cliente.
- Por el canal van las órdenes que cambian algo: tomar otra interfaz, alternar,
  configurar, cancelar, despejar, corrientes, reiniciar, suspender y reanudar.
- Ningún lado se fía del otro: se copia de la memoria compartida y se comprueba después.
- Un `leer` o `escribir` que vence cancela todo lo encolado en ese punto.

### Módulos que hay
- `ctl-almacenamiento-ahci`: [SATA con AHCI](ctl-almacenamiento-ahci.md).
- `ctl-almacenamiento-nvme`: [NVMe](ctl-almacenamiento-nvme.md).
- `ctl-red-rtl8168`: Realtek RTL8168/8111 (`10ec:8168`), el Ethernet de la máquina de
  César. Lo que hace: [red](red.md) e [I-028](../investigacion/externa/I-028.md).
  También las demás versiones: [ctl-red-rtl8168](ctl-red-rtl8168.md).
- [ctl-red-rtl8125](ctl-red-rtl8125.md) y [ctl-red-rtl8139](ctl-red-rtl8139.md).
- `ctl-red-e1000`, `-e1000e`, `-igb` e `-igc`: Ethernet Intel de 1 y 2.5 Gbit/s, sobre
  [intel-gbe](intel-gbe.md).
- `ctl-usbc-ucsi-acpi`, `-ccgx`, `-tcpci`, `-rt1711h`, `-fusb302` y `-tps6598x`: los
  puertos USB-C. Lo que hacen: [usbc](usbc.md).
- `ctl-thunderbolt-intel-discreto`, `ctl-thunderbolt-intel-integrado` y
  `ctl-thunderbolt-generico` (clase 0C0340: AMD, ASMedia y los que vengan), sobre
  `usuario/controladores-comun/nhi`. Lo que hacen: [usb4](usb4.md).
- `ctl-video-amdgpu`: las Radeon de Vega a RDNA 4, integradas y tarjetas: [ctl-video-amdgpu](ctl-video-amdgpu.md).
- `ctl-red-tg3`, `-bnx2`, `-bnx2x` y `-bnxt`: Ethernet Broadcom, sobre [comun-broadcom](comun-broadcom.md).
- `ctl-plataforma-nuvoton`, `-ite`, `-fintek`, `-sensores-i2c`, `-sensores-cpu`, `-movimiento-luz`,
  `-vigilantes`, `-ipmi` y `-rgb`: [plataforma](plataforma.md). `Termometro` (en `buses/concesion`)
  es la temperatura que el servicio entrega como `temperatura-nucleo`.
- `ctl-plataforma-bateria-acpi`, `-tapa-botones`, `-brillo-acpi`, `-termica-acpi`, `-wmi` y `-tpm`:
  [plataforma](plataforma.md).
- `ctl-bluetooth-usb`: adaptadores Bluetooth USB genéricos: [ctl-bluetooth-usb](ctl-bluetooth-usb.md).
- `ctl-sonido-hda`: cualquier controlador HD Audio. Lo que hace:
  [ctl-sonido-hda](ctl-sonido-hda.md).
- `ctl-almacenamiento-ide`, `-sata-propia`, `-ufs`, `-intel-vmd`, `-usb-masa` y `-usb-uas`: discos
  por [IDE](ctl-almacenamiento-ide.md), [SATA de otros fabricantes](ctl-almacenamiento-sata-propia.md),
  [UFS](ctl-almacenamiento-ufs.md), [VMD](ctl-almacenamiento-intel-vmd.md) y [USB](usb-almacen.md).
- `ctl-red-usb-cdc`, `-usb-asix`, `-usb-realtek`, `-usb-otros` y `-usb-iphone`: red por USB, sobre
  [red-usb](red-usb.md).
- `ctl-entrada-i8042`, `-hid-i2c`, `-hid-usb` y `-precision`: [entrada](entrada.md).
- `ctl-almacenamiento-mpt`, `-mpt-sas`, `-mpi3` y `-megaraid`: SAS y RAID de Broadcom/LSI, sobre [lsi](lsi.md).
- `ctl-sonido-realtek`, `-conexant`, `-cirrus`, `-idt`, `-via`, `-analog`, `-creative`, `-cmedia`,
  `-senarytech`, `-hdmi-intel`, `-hdmi-nvidia` y `-cs35l`: códecs y amplificadores, sobre [codec-hda](codec-hda.md).
- `ctl-red-mlx4`, `-mlx5`, `-ena` y `-gve`: Mellanox, Amazon y Google, sobre [rednube](rednube.md).
- `ctl-bluetooth-intel`, `-realtek`, `-mediatek`, `-qualcomm` y `-broadcom`: chips Bluetooth que piden
  firmware, sobre [bluetooth-transporte](bluetooth-transporte.md).
- `ctl-sonido-usb-audio`, `-usb-midi` y `-midi-serie`: [USB Audio](ctl-sonido-usb-audio.md) y
  [MIDI](ctl-sonido-usb-midi.md).
- `ctl-impresion-usb` y `-ipp-usb`: impresoras y escáneres por USB: [impresion](impresion.md).
- `ctl-almacenamiento-hpsa`, `-aacraid`, `-smartpqi` y `-pm80xx`: RAID y SAS de HPE y Adaptec, sobre [hba](hba.md).
- `ctl-wifi-broadcom-fmac`, `-broadcom-smac` y `-marvell`: [broadcom-bus](broadcom-bus.md) y
  [ctl-wifi-marvell](ctl-wifi-marvell.md).
- `ctl-almacenamiento-sdhci`, `-rtsx-pci`, `-rtsx-usb` y `-alcor`: SD, eMMC y SDIO, sobre [sdmmc](sdmmc.md).
- `ctl-entrada-xbox`, `-playstation`, `-nintendo`, `-mandos`, `-steam`, `-volantes` y `-logitech`:
  mandos, volantes y receptores: [entrada](entrada.md).
- `ctl-entrada-elan-i2c`, `-goodix`, `-elants`, `-raydium`, `-silead`, `-atmel-mxt`, `-cypress-i2c`,
  `-synaptics-rmi`, `-apple-usb`, `-apple-spi`, `-wacom`, `-huion-uclogic` y `-hid-spi`: paneles,
  pantallas táctiles, lápices y tabletas, sobre [tactil](tactil.md) y [hid](hid.md).
- `ctl-modem-usb-mbim`, `-usb-qmi`, `-usb-serie`, `-mhi`, `-t7xx` y `-iosm`: [modem](modem.md).
- `ctl-wifi-realtek-n-usb`, `-n-pcie`, `-n-sdio` y `-realtek-g`: wifi Realtek a/b/g/n, sobre
  [realtek-wifi-n](realtek-wifi-n.md).
- `ctl-periferico-ftdi`, `-cp210x`, `-ch34x`, `-pl2303`, `-cdc-acm`, `-serie-varios`, `-uart-pci`,
  `-paralelo`, `-ccid`, `-nfc` y `-fido`: puertos serie y paralelo, tarjetas, NFC y llaves de
  seguridad: [buses](buses.md).
- `ctl-video-intel-gen4`: gráficas Intel de generación 4 a 8, sobre [intel-pantalla](intel-pantalla.md).
- `ctl-plataforma-asus`, `-lenovo-ideapad`, `-lenovo-thinkpad`, `-lenovo-wmi`, `-dell`, `-dell-ddv`,
  `-alienware`, `-hp`, `-acer`, `-msi`, `-msi-ec`, `-samsung`, `-toshiba`, `-huawei`, `-framework`,
  `-surface`, `-surface-botones`, `-lg`, `-sony`, `-sony-spic`, `-fujitsu`, `-gigabyte`, `-apple` y
  `-apple-gmux`, y `ctl-entrada-hid-sam`: marcas de equipos: [plataforma](plataforma.md).
- `ctl-video-nvidia-clasica`, `-nvidia-gsp`, `-displaylink`, `-virtio-gpu`, `-qxl`, `-bochs`, `-vmware-svga`, `-vbox` y
  `-hyperv`: [video](video.md).
- `ctl-camara-uvc`, `-int3472`, `-sensor`, `-ipu3`, `-ipu6` y `-tv-usb`: [camara](camara.md).
- `ctl-buses-virtio-pci`, `-virtio-mmio`, `-virtio-balloon`, `-virtio-rng`, `-virtio-console`,
  `-virtio-vsock`, `-hv-vmbus`, `-vmware`, `-vbox` y `-xen`, y `ctl-red-virtio-net`, `-vmxnet3`,
  `-hv-netvsc` y `-xen-netfront`: máquinas virtuales: [virtio](virtio.md), [anfitriones](anfitriones.md).
- `ctl-entrada-ithc` y `-ipts`: pantallas táctiles de Surface: [entrada](entrada.md).
- `ctl-wifi-intel` y `-intel-dvm`: wifi Intel, sobre [intel-wifi](intel-wifi.md). El primero pide su aparato
  como `pci-con-firmware`: la función PCI, su aparato del ACPI y las variables de UEFI del wifi.
- `ctl-video-intel-gen9` y `-intel-xe`: gráficas Intel de generación 9 a Xe2, sobre
  [intel-graficas](intel-graficas.md).
- `ctl-entrada-bluetooth` y `ctl-sonido-bluetooth`: lo que llega por Bluetooth: [bluetooth](bluetooth.md).
- `ctl-plataforma-npu-intel`, `-npu-amd` y `-huella-*`: aceleradores y lectores de huella:
  [plataforma](plataforma.md), [lector-huella](lector-huella.md).
- `ctl-wifi-ath5k`, `-ath9k`, `-ath9k-htc` y `-carl9170`: wifi Atheros, sobre [atheros-hal](atheros-hal.md).
- `ctl-wifi-realtek-ac` y `-realtek-ax`: wifi Realtek nuevos, sobre [realtek-wifi](realtek-wifi.md).
- `ctl-video-radeon-gcn`: gráficas AMD GCN, con el BIOS de video por `atom`.
- `ctl-camara-isp4`: cámaras MIPI de AMD: [ctl-camara-isp4](ctl-camara-isp4.md).
- `ctl-wifi-ath6kl`, `-ath10k`, `-ath11k` y `-ath12k`: wifi Qualcomm, sobre [comun-qualcomm-wifi](comun-qualcomm-wifi.md).
- `ctl-wifi-mt7601u`, `-mt76x`, `-mt7915`, `-mt792x` y `-ralink`: wifi MediaTek y Ralink, sobre
  [mediatek-wifi](mediatek-wifi.md) los de MediaTek.
- `ctl-sonido-intel-dsp` y `-amd-acp`: sonido por DSP, sobre [sof](sof.md), [soundwire](soundwire.md) y
  [codecs-soc](codecs-soc.md).
- `ctl-integracion-*`: lo que ofrece la máquina anfitriona: [integracion](integracion.md).

### Lo del equipo, sin sus recursos (E-423)
Un servicio no recibe el recurso de las variables de UEFI, el del ACPI ni el de la memoria física para leer un dato:
quien lo lanza lee solo lo pedido (`del_equipo::reunir`) y se lo pasa como archivo (`del_equipo::abrir`,
`Leido::de_bytes`). El servicio se lo da a los módulos que lo usan con `Modulos::dar_datos` y `dar_memoria`, y ellos lo
encuentran en `Contexto::datos` y `Contexto::memorias`.

## Se toca libremente
Los módulos (menos lo protegido), los textos, y agregar reglas, ayudas o familias.

## No tocar sin revisar
Las cuatro zonas protegidas. Tampoco el nombre `nuvarok_modulo` ni las opciones de
`usuario/controladores/enlace.rs`: el cargador cuenta con ellas.

## Dónde tener más cuidado
- **Un módulo no está aislado de su servicio**: un puntero malo rompe a los dos.
- `modulo!` guarda la función de inicio como un puntero sin tipo; quien la llama
  comprueba antes que la familia de la ficha sea la suya.

### Lo que falta
- Tienen trait `almacenamiento`, `camara`, `bluetooth`, `entrada`, `impresion`, `modem`, `periferico`, `plataforma`, `red`, `wifi`, `sonido`, `video`, `buses`, `usbc`, `usb` y `thunderbolt`. Las demás
  familias son un archivo con su propósito: un módulo suyo no se puede escribir hasta ponerlo.
- `remoto` no tiene HDA ni Bluetooth (de un aparato de Bluetooth publicado,
  `sonido` entrega a su módulo el canal tal cual); `remoto::usb` no deja elegir en qué trama empieza una isócrona.
- Nada de la familia `usb` ni de `remoto::usb` se ha probado.

## Pruebas
Sección «catálogo de controladores» y «red por la Ethernet de la máquina» de
[inicio](inicio.md): el módulo del RTL8168 se elige, se carga y arranca. Sin probar
en la máquina real.
