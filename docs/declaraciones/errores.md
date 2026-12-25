---
id: errores
tipo: declaracion
capa: base
codigo: nucleo/src/errores/ y nucleo/src/llamadas/errores.rs
depende_de: [nucleo, comun, cpu, aparatos, reloj, tareas, sinc, objetos, energia, registro, fallos, llamadas, acpi, memoria]
decisiones: [D-011, D-021, D-029, D-031, D-035]
errores: [E-329]
zonas_protegidas:
  - ruta: nucleo/src/errores/mca.rs#configurar_esta_cpu
    huella: ""
    motivo: "Cada MSR que se escribe se comprobó contra el PPR de la familia 19h: solo bancos con IPID distinto de 0, CONFIG solo con McaX, tipo de diferidos (si está admitido y sin elegir) y habilitación del umbral, LVT extendidas solo si están libres o ya tienen nuestro vector. Un MSR equivocado da #GP en el núcleo o una interrupción sin dueño que congela la máquina."
  - ruta: nucleo/src/errores/mca.rs#escanear
    huella: ""
    motivo: "STATUS solo se limpia escribiendo 0 (escribir otra cosa da #GP sin McStatusWrEn) y solo si no cambió desde la lectura; los no corregidos con EN los atiende #MC y no se tocan fuera del arranque. La cola se toma durante leer y limpiar cada banco para que dos CPU que comparten banco no lo cuenten dos veces."
  - ruta: nucleo/src/errores/memoria.rs#leer_smn
    huella: ""
    motivo: "El índice SMN (0x60/0x64 del 00:00.0 de AMD) es un par compartido: se lee por `energia::leer_smn`, que tiene el único candado (E-329), y solo para leer. Escribir por SMN puede cambiar la configuración del controlador de memoria."
---

# errores

## Qué hace y qué promete
Atiende los errores de hardware de la memoria y del procesador que no son
la excepción #MC (esa la sigue atendiendo [fallos](fallos.md)): los que el
hardware corrigió o difirió. Los de PCIe (AER) son parte de
[aparatos](aparatos.md) (`aparatos/errores_pcie.rs`); esta pieza solo suma
sus totales. Investigación: [I-023](../investigacion/externa/I-023.md) y, para los
demás procesadores, [I-061](../investigacion/externa/I-061.md).

### Machine check (`errores/mca.rs`)
- `iniciar()` llama `configurar_esta_cpu` en todas las CPU
  (`ipi::llamar_en_todas`), en cualquier procesador con MCE y MCA. En los AMD con
  SMCA, en cada CPU: primero
  guarda lo que haya quedado del firmware o del arranque anterior; si hay
  SMCA y SUCCOR y LVT extendidas, programa las LVT del umbral y de los
  diferidos (desplazamientos leídos de `MCA_INTR_CFG`) al vector
  `VECTOR_ERRORES_MCA` (0xF6); `MCG_CTL` en 1 si existe; en cada banco con
  bloque (IPID ≠ 0): `MCA_CTL` en 1, `MCA_CONFIG` con McaX, diferidos por
  APIC (si el banco lo admite y estaba sin elegir) y umbral habilitado (si
  lo tiene); umbral del contador de corregidos en 16 (cuenta precargada en
  0xFFF − 16), interrupción por APIC si hay LVT. Pone CR4.MCE (el núcleo no
  lo ponía: sin él un no corregido apaga el procesador sin rastro). Arma un
  sondeo de 5 s (1 s de holgura) en cada CPU, cada una en su lugar del periodo
  para que no se esperen en el candado de la cola (2026-12-23: está escrito, sin
  probar en la máquina real).
- `escanear(origen)`: lee STATUS, ADDR, MISC0, IPID, SYND y DESTAT/DEADDR
  de cada banco, guarda la copia cruda en una cola fija de 64 (los que no
  caben se cuentan como perdidos) y limpia. Origen: arranque, sondeo o
  interrupción.
- Interrupción 0xF6: escanea, rearma los contadores desbordados y despierta
  al hilo. Más de 50 por segundo en una CPU = tormenta: esa CPU pasa a
  umbral máximo (0xFFF) y queda contado.
- Al despertar de S3 sube la generación y reconfigura la CPU de arranque;
  las demás se reconfiguran en su próximo sondeo.

- **AMD sin SMCA:** bancos en 0x400 + 4·b. Las familias 10h, 12h, 14h y 16h tienen
  umbral con interrupción; K8 y la 15h, solo sondeo.
- **Intel:** CMCI por banco (cada banco es de la primera CPU que lo toma), LMCE si
  el firmware lo permite, y el mismo sondeo. Si la HEST dice que los corregidos son
  del firmware, no se tocan (`PRIMERO_FIRMWARE`).
- `bancos.rs`: gravedad en Intel (`gravedad_intel`), página dañada
  (`pagina_intel`), errores falsos por errata (`es_falso`), nombre de cada banco
  y su código en palabras. `fallos` lo usa también.
- Todo esto y lo de APEI es del 2026-12-25: está escrito, sin probar en la máquina real.

### Errores del firmware (`errores/apei.rs`)
- `leer_hest`: fuentes genéricas (tipos 9 y 10). El hilo «errores» las mira cada
  cierto periodo, registra cada entrada (la de memoria, interpretada; las demás,
  en crudo) y la reconoce.
- `informar_bert`: al arrancar, lo que quedó de un fallo que acabó en reinicio.

### Memoria dañada
Una página que el hardware da por perdida pasa a `memoria::apartar_danada`: si es
de un objeto de memoria, no se vuelve a entregar.

### Memoria (`errores/memoria.rs`)
- ECC por canal leyendo por SMN los registros del UMC (canal en uso,
  ECC habilitado, DIMM con ECC). Al arrancar el registro dice el veredicto:
  `ECC_SI`, `ECC_PARCIAL`, `ECC_NO` (aviso: «la memoria NO tiene ECC: sus
  errores no se detectan ni se corrigen; se siguen vigilando los demás
  bancos del procesador y PCIe») o `ECC_DESCONOCIDO`. Lo demás sigue
  funcionando en todos los casos.
- `traducir(normalizada, canal)`: dirección del sistema desde la del UMC,
  solo con tejido de datos DF2 o DF3 sin intercalado con hash; si no se
  puede, el error queda sin dirección y el registro dice por qué.

### Hilo «errores» (`errores/mod.rs`)
- Saca la cola de a 16, decodifica (bloque por `nombre_bloque` de
  `fallos`; UMC: canal = `IPID[31:0] >> 20`, chip select = `SYND[2:0]`,
  DIMM = cs >> 1, síndrome), cuenta por canal y DIMM (o en «otros»),
  registra el error completo (STATUS con `escribir_codigo_error`, dirección,
  MISC, IPID, SYND, CPU, banco, origen) con un límite de 20 por segundo para
  los corregidos (los callados se cuentan y se dicen después) y avisa a los
  suscritos con `paquete::ERROR_MEMORIA`: `datos[0]` = clase | banco << 8 |
  canal << 16 | DIMM << 24 | CPU << 32 | HardwareID << 48, `datos[1]`
  generación, `datos[2]` dirección del sistema o `SIN_DIRECCION`,
  `datos[3]` STATUS o DESTAT. Clase: `error_memoria::{CORREGIDO, DIFERIDO,
  NO_CORREGIDO}`.

### Llamadas (`llamadas/errores.rs`)
Todas, menos `AparatoErrores`, exigen un recurso `ErroresHardware` (14) o
el raíz; otro da `SinDerechos`.
- `ErroresContadores` (248): `ContadoresErrores` (ECC, canales, bancos,
  SMCA, CPU configuradas, CPU con interrupción, por canal y DIMM, otros
  bancos, sondeos, interrupciones, perdidos, generación y los totales de AER
  de `aparatos::errores_pcie::totales`).
- `ErroresSuscribir` (249): puerto con `ESCRIBIR`; devuelve la generación
  actual (sin el bit 63). Hasta 64 suscripciones; las de puertos cerrados
  se borran solas.
- `ErroresAer` (250): `EstadoAer` de una función (ver `aparatos`);
  dirección inexistente → `NoEncontrado`.
- `AparatoErrores` (251): manija de `Aparato` con `LEER` y puerto con
  `ESCRIBIR` (ver `aparatos`).

## Se toca libremente
- Los textos del registro y los nombres de bloque.
- El periodo de sondeo, el umbral (16), el límite de tormenta (50/s), el
  límite de registros por segundo (20) y el largo de la cola (64).

## No tocar sin revisar
- `mca.rs#configurar_esta_cpu`: solo los bits comprobados de cada MSR;
  las LVT extendidas solo si están libres.
- `mca.rs#escanear`: STATUS se limpia escribiendo 0 y solo si no cambió;
  los no corregidos con EN son del #MC; cola tomada durante leer y limpiar.
- `memoria.rs#leer_smn`: solo lectura, por `energia::leer_smn`.

## Dónde tener más cuidado
- **Interrupción 0xF6 y EOI.** El EOI lo pone `idt` después del manejador;
  el manejador no duerme ni pide memoria (solo la cola fija y despertar).
- **Bancos compartidos.** Varias CPU ven el mismo banco (UMC, tejido): la
  cola tomada durante la lectura y limpieza evita contar dos veces.
- **Sin ECC (lo esperado en el 5600G de César).** Los bancos UMC existen y
  no dan errores: no es una falla; el registro lo dice una vez al arrancar.
- **Traducción de direcciones.** Algunos bits del tejido de Cezanne se
  supusieron (ver «Por investigar» de I-023); una dirección imposible se
  descarta y el error queda sin dirección.
- **S3.** Los participantes corren solo en la CPU de arranque sin
  interrupciones; las demás CPU se reconfiguran desde su sondeo comparando
  la generación.

## Lo que falta
- ERST (guardar errores en el firmware) y EINJ (provocarlos): no se leen.
- `_OSC` de APEI: no se negocia; se atiende lo que el firmware ya describe.
- Las fuentes que avisan por NMI o SCI se ven en el sondeo, con ese retraso. Si
  una fuente mueve su bloque de estado, no se sigue.
- AMD: un dato dañado que leyó un programa sigue siendo fatal para la máquina.
- Páginas dañadas libres, del núcleo o de tablas: solo se registran.
- Más de 32 bancos por CPU: los demás no se miran.

## Pruebas
La sección «errores de hardware» de [inicio](inicio.md) deriva un recurso
`ErroresHardware`, lee `ErroresContadores` (exige ECC en rango, al menos
una CPU configurada y al menos un sondeo hecho) y muestra ECC, canales,
bancos y totales; lee `ErroresAer` de cada puerto raíz (si el núcleo lo
atiende con interrupción, el comando de raíz debe tener los 3 bits);
suscribe un puerto a `ErroresSuscribir` y a `AparatoEventos` y exige que
no llegue nada que no sea un aviso de error bien formado; comprueba
`SinDerechos` con un recurso `Reloj` y `NoEncontrado` con una dirección
sin aparato. Todo es lectura; no se toca almacenamiento.

Prueba en la máquina real de César (2026-12-20): la sección «errores de
hardware» de `inicio` pasó completa; el resumen fue 239 pruebas, 232 bien,
6 con fallo (ninguno de esta pieza) y 1 no soportada.
