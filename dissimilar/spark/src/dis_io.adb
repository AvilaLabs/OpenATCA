pragma SPARK_Mode (Off);

with Ada.Command_Line;
with Interfaces.C;
with System;

package body Dis_IO is

   use Interfaces.C;

   type Pollfd is record
      Fd      : int;
      Events  : short;
      Revents : short;
   end record
   with Convention => C;

   type Timespec is record
      Sec  : long;
      Nsec : long;
   end record
   with Convention => C;

   function C_Read (Fd : int; Buf : System.Address; N : size_t) return long
   with Import, Convention => C, External_Name => "read";

   function C_Write (Fd : int; Buf : System.Address; N : size_t) return long
   with Import, Convention => C, External_Name => "write";

   function C_Open (Path : char_array; Flags : int; Mode : int) return int
   with Import, Convention => C, External_Name => "open";

   function C_Poll (Fds : System.Address; N : unsigned_long; Timeout : int) return int
   with Import, Convention => C, External_Name => "poll";

   function C_Clock (Id : int; T : System.Address) return int
   with Import, Convention => C, External_Name => "clock_gettime";

   In_Fd  : int := 0;
   Out_Fd : int := 1;

   O_Wronly_Creat_Trunc : constant int := 16#241#;   --  O_WRONLY | O_CREAT | O_TRUNC on Linux

   procedure Say_Error (Message : String) is
      Text : constant String := "dis_spark: " & Message & Character'Val (10);
      R    : long;
      pragma Unreferenced (R);
   begin
      R := C_Write (2, Text'Address, size_t (Text'Length));
   end Say_Error;

   --  A decimal number of digits only, up to 12 of them.
   procedure Number (Text : String; Value : out I64; Ok : out Boolean) is
   begin
      Value := 0;
      Ok := Text'Length in 1 .. 12;
      if Ok then
         for C of Text loop
            if C in '0' .. '9' then
               Value := Value * 10 + I64 (Character'Pos (C) - Character'Pos ('0'));
            else
               Ok := False;
            end if;
         end loop;
      end if;
   end Number;

   procedure Setup (Cfg : out Config) is
      use Ada.Command_Line;
      I        : Positive := 1;
      Ok       : Boolean;
      Val      : I64;
      In_Path  : String (1 .. 4096);
      In_Len   : Natural := 0;
      Out_Path : String (1 .. 4096);
      Out_Len  : Natural := 0;
   begin
      Cfg := (others => <>);
      Cfg.Valid := True;
      while I <= Argument_Count loop
         declare
            Opt : constant String := Argument (I);
         begin
            if I = Argument_Count then
               Say_Error ("option " & Opt & " has no value");
               Cfg.Valid := False;
               return;
            end if;
            declare
               Arg : constant String := Argument (I + 1);
            begin
               if Opt = "--input" then
                  if Arg'Length > In_Path'Length then
                     Say_Error ("input path too long");
                     Cfg.Valid := False;
                     return;
                  end if;
                  In_Path (1 .. Arg'Length) := Arg;
                  In_Len := Arg'Length;
               elsif Opt = "--out" then
                  if Arg'Length > Out_Path'Length then
                     Say_Error ("output path too long");
                     Cfg.Valid := False;
                     return;
                  end if;
                  Out_Path (1 .. Arg'Length) := Arg;
                  Out_Len := Arg'Length;
               elsif Opt = "--min-h-m" or else Opt = "--min-v-ft" or else Opt = "--max-cycles" then
                  Number (Arg, Val, Ok);
                  if not Ok then
                     Say_Error (Opt & " takes a whole number");
                     Cfg.Valid := False;
                     return;
                  end if;
                  if Opt = "--min-h-m" then
                     Cfg.H_Given := True;
                     Cfg.Min_H_M := Val;
                  elsif Opt = "--min-v-ft" then
                     Cfg.V_Given := True;
                     Cfg.Min_V_Ft := Val;
                  else
                     Cfg.Max_Cycles := Val;
                  end if;
               else
                  Say_Error ("unknown option " & Opt);
                  Cfg.Valid := False;
                  return;
               end if;
            end;
         end;
         I := I + 2;
      end loop;
      if In_Len > 0 and then In_Path (1 .. In_Len) /= "-" then
         In_Fd := C_Open (To_C (In_Path (1 .. In_Len)), 0, 0);
         if In_Fd < 0 then
            Say_Error ("cannot open " & In_Path (1 .. In_Len));
            Cfg.Valid := False;
            return;
         end if;
      end if;
      if Out_Len > 0 and then Out_Path (1 .. Out_Len) /= "-" then
         Out_Fd := C_Open (To_C (Out_Path (1 .. Out_Len)), O_Wronly_Creat_Trunc, 8#644#);
         if Out_Fd < 0 then
            Say_Error ("cannot open " & Out_Path (1 .. Out_Len));
            Cfg.Valid := False;
         end if;
      end if;
   end Setup;

   procedure Wait_Input (Timeout_Ms : Natural; Ready : out Boolean) is
      P : Pollfd := (Fd => In_Fd, Events => 1, Revents => 0);
      R : constant int := C_Poll (P'Address, 1, int (Timeout_Ms));
   begin
      Ready := R /= 0;
   end Wait_Input;

   procedure Read_Some
     (Into   : in out Byte_Array;
      First  : Natural;
      Max    : Natural;
      Got    : out Natural;
      Status : out Read_Status)
   is
      N : constant long := C_Read (In_Fd, Into (First)'Address, size_t (Max));
   begin
      if N > 0 then
         Got := Natural (N);
         Status := Got_Data;
      elsif N = 0 then
         Got := 0;
         Status := End_Of_Input;
      else
         Got := 0;
         Status := Read_Failed;
      end if;
   end Read_Some;

   procedure Write_Out (Data : Byte_Array; Len : Natural; Ok : out Boolean) is
      Done : Natural := 0;
      N    : long;
   begin
      Ok := True;
      while Done < Len loop
         N := C_Write (Out_Fd, Data (Data'First + Done)'Address, size_t (Len - Done));
         if N <= 0 then
            Ok := False;
            return;
         end if;
         Done := Done + Natural (N);
      end loop;
   end Write_Out;

   function Clock (Id : int) return I64 is
      T : Timespec;
      R : constant int := C_Clock (Id, T'Address);
   begin
      if R /= 0 or else T.Sec < 0 then
         return 0;
      end if;
      return I64 (T.Sec) * 1_000_000_000 + I64 (T.Nsec);
   end Clock;

   procedure Wall_Ms (Ms : out I64) is
   begin
      Ms := Clock (0) / 1_000_000;
   end Wall_Ms;

   procedure Mono_Us (Us : out I64) is
   begin
      Us := Clock (1) / 1_000;
   end Mono_Us;

end Dis_IO;
