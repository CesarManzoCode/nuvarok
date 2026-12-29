---
id: wmi
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/wmi
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035]
errores: [E-437]
zonas_protegidas: []
---

# wmi

El mapeador ACPI-WMI (`PNP0C14`), para el módulo genérico
[ctl-plataforma-wmi](ctl-plataforma-wmi.md) y los de cada marca. Fuentes en
[I-083](../investigacion/externa/I-083.md).

## Qué hace y qué promete
- Lee `_WDG` y nombra cada bloque por su GUID.
- `consultar` (`WQ`, activando antes los caros y mandando la instancia solo si la toma), `fijar` (`WS`), `llamar` (`WM`), `activar`
  (`WE`) y `suceso` (`_WED`).
- `esquema`: descomprime y lee el MOF binario: clases, datos en el orden de `WmiDataId`,
  métodos con su número y sus parámetros.
- Lo que no cabe o no se entiende es un fallo, nunca una lectura fuera de sitio.

## Se toca libremente
Todo, mientras no cambien las funciones públicas.

## No tocar sin revisar
Nada declarado.

## Dónde tener más cuidado
Los datos son del firmware: todo acceso va comprobado.

## Pruebas
Ninguna.

## Lo que falta
- `WS` y `WM` de bloques de cadena no convierten el texto: quien llama pasa los bytes.
- Los sabores de los calificadores del MOF no se leen.
