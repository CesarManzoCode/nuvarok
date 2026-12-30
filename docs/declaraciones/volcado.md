---
id: volcado
tipo: declaracion
capa: base
codigo: nucleo/src/fallos/volcado.rs y comun/src/volcado.rs
depende_de: [comun, arranque, fallos, cpu, memoria, registro, tareas, seguridad, programas]
decisiones: [D-011, D-012, D-029, D-035]
errores: [E-453]
zonas_protegidas:
  - ruta: comun/src/volcado.rs
    huella: ""
    motivo: "Formato que escribe un núcleo y lee el arranque siguiente (posiblemente de otra versión): cambiar tamaños, desplazamientos o la suma de verificación sin subir VERSION hace que un volcado bueno no valide o que uno viejo se lea mal."
  - ruta: nucleo/src/fallos/volcado.rs#guardar_en_fallo
    huella: ""
    motivo: "Corre en el fallo, con las demás CPU detenidas: sin memoria dinámica, sin candados que esperen, copias con region::leer_nucleo, cabecera al final y WBINVD."
---

# volcado

Volcado de memoria de un fallo del núcleo, guardado en una región física que
sobrevive al reinicio y entregado a `inicio` en el arranque siguiente.
Investigación base: [I-022](../investigacion/externa/I-022.md) (parte 8).
Se apoya en el registro persistente de [registro](registro.md) y en la
pantalla de [fallos](fallos.md); cumple [D-035](../decisiones/D-035.md): lo
que falló se puede ver completo también después.

## Qué hace y qué promete

### Región
- El cargador reserva la región persistente en una dirección fija (prueba
  0x0F00_0000, 0x1F00_0000 y 0x3F00_0000): primero 16 MiB y, si no hay lugar
  en ninguna, 1 MiB. El primer MiB es del registro persistente; desde el MiB 1
  (`DESPLAZAMIENTO_EN_REGION`) va el volcado. Con 1 MiB no hay volcado y el
  núcleo lo avisa en el registro.
- El último MiB es de la caja de [medicion](medicion.md), si la región mide al menos 5 MiB.
- Nada de la región entra a la memoria física general; nunca se toca el disco.

### Al fallar
- El bloque «volcado» de la pantalla de fallos (antes del pie) llama a
  `guardar_en_fallo`, que escribe, en este orden y mientras quepa:
  1. `CAUSA`: el texto de la causa.
  2. `CPU` de la CPU dueña (`CpuVolcado`: 22 registros, CR0, CR2, CR3, CR4,
     EFER, SSP y GS base) y su `PILA` (16 KiB desde su rsp).
  3. `PAGINA` (4 KiB) y `TABLAS` (caminata de las tablas de páginas) de las
     direcciones del fallo: CR2, rip y rsp (índices 0, 1 y 2).
  4. `REGISTRO`: las últimas 400 líneas del registro (como mucho 128 KiB).
  5. `HILOS`: un `HiloVolcado` por hilo (id, proceso, estado, CPU, rsp, tope
     de su pila del núcleo, nombre), si la lista se pudo tomar sin esperar.
  6. `EVENTOS`: los últimos 256 eventos de seguridad.
  7. `CPU` y `PILA` de cada otra CPU detenida (lo que dejó su instantánea).
  8. `MEMORIA_NUCLEO`: la memoria de datos del núcleo, la que quepa, en
     trozos (las páginas sin mapear se saltan).
- La cabecera se escribe al final, con las sumas de verificación de la
  cabecera y de los datos, y se vacía la caché con `WBINVD`: un volcado
  cortado no valida. El fallo nuevo pisa el volcado anterior que no se
  hubiera entregado.

### En el arranque siguiente
- `fallos::iniciar` valida la región (`Volcado::analizar`): si vale, lo dice
  en el registro con causa, CPU y rip; si tiene la firma pero no valida, lo
  dice y la borra.
- `programas::carga` lo copia a un objeto de memoria y se lo entrega a
  `inicio` como memoria de solo lectura con el papel `VOLCADO_PREVIO` (12);
  después borra la firma en la región para no entregarlo dos veces. La
  biblioteca lo deja en `Inicio::volcado_previo()`.
- `inicio` muestra su resumen en la sección «seguridad» (causa, CPU, rip,
  registros de cada CPU, hilos y las últimas líneas del registro).

### Formato (`comun::volcado`)
- Todo en little-endian, desde el byte 0 de la región:
  - **Cabecera** de 128 bytes:

| Desplazamiento | Campo | Contenido |
|---|---|---|
| 0 | `firma` | `"NVKVOL01"` |
| 8 | `version` (u32) | 1 |
| 12 | `tamano_cabecera` (u32) | 128 |
| 16 | `tamano` | bytes usados en total |
| 24 | `suma_datos` | suma de verificación de los bytes 128 .. `tamano` |
| 32 | `suma_cabecera` | suma de la cabecera con este campo en 0 |
| 40 | `instante_ns` (i64) | instante monotónico del fallo |
| 48 | `tsc` | TSC del fallo |
| 56 | `cpu_duena`, `cantidad_secciones` (u32) | |
| 64 | `causa`, `vector` (u32) | `causa::*` y vector de la excepción |
| 72 | `codigo_error` | |
| 80 | `rip`, `cr2`, `rsp` | de la CPU dueña |
| 104 | `cpus`, `relleno` (u32) | CPU en total |
| 112 | `reservado` [2] | 0 |

  - **Tabla de secciones**: 128 entradas de 32 bytes desde el byte 128:
    `tipo` (u32), `indice` (u32), `desplazamiento` (desde el inicio),
    `largo` y `direccion` (dirección de origen, si tiene).
  - **Datos** desde el byte 4224 (`INICIO_DATOS`), alineados a 16.
- La suma de verificación es FNV-1a de 64 bits plegada (`suma`).
- Causas (`causa::*`): 1 excepción, 2 pánico, 3 bloqueo, 4 vigilante,
  5 machine check, 6 protección (canario roto), 7 prueba.
- Secciones (`seccion::*`): 1 causa, 2 CPU, 3 pila, 4 página, 5 tablas,
  6 registro, 7 hilos, 8 eventos, 9 memoria del núcleo.
- `CpuVolcado` (256 bytes), `CadenaTablas` (48 bytes) y `HiloVolcado`
  (64 bytes) tienen su tamaño comprobado al compilar.
- `Volcado::analizar` comprueba firma, versión, tamaños, que cada sección
  quede dentro y las dos sumas; da la cabecera, las secciones, `buscar`,
  `causa()` (el texto), `cpus()` e `hilos()`. `Escritor` arma uno sobre un
  búfer: secciones primero, cabecera al final (`terminar`).

## Se toca libremente
Cuánto se guarda de cada cosa (pila por CPU, líneas del registro, eventos)
y el orden de las secciones, mientras quepa la tabla de secciones.

## No tocar sin revisar
- `comun/src/volcado.rs`: el formato entero; un cambio sube `VERSION`.
- `nucleo/src/fallos/volcado.rs#guardar_en_fallo`: ver motivo arriba.
- `arranque/src/main.rs#reserva` (protegida en [arranque](arranque.md)): las
  direcciones de la región persistente.

## Dónde tener más cuidado
- Todo lo del fallo corre con la máquina rota: cada copia de memoria del
  núcleo pasa por `region::leer_nucleo`, que se detiene ante páginas sin
  mapear; la lista de hilos se toma con `try_lock` y si no se puede, se omite.
- Sin `WBINVD` el volcado puede quedar en la caché y perderse al reiniciar.
- Si el firmware borra la memoria en el reinicio, no hay volcado: el núcleo
  dice en el registro «sin volcado del arranque anterior».

## Pruebas
Sección «seguridad» de `inicio`:
- «Volcado de prueba»: `SeguridadProbar(VOLCADO)` arma un volcado de causa
  prueba en memoria (con las mismas funciones que usa el fallo) y lo devuelve;
  `inicio` lo mapea y lo valida con `comun::volcado`, y exige la CPU, los
  hilos y el registro.
- «Volcado del fallo del arranque anterior»: si `inicio` recibió
  `VOLCADO_PREVIO`, lo valida y muestra su resumen.
- Para probarlo de punta a punta: arrancar con `probar_fallo=canario` (o
  `pila_sombra`), dejar que el núcleo caiga a la pantalla de fallos, reiniciar
  y ver el resumen en el arranque siguiente.
